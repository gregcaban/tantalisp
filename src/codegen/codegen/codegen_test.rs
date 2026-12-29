#[cfg(test)]
mod codegen_test {
    use crate::{Backend, Tantalisp};
    use crate::ir::ir_types::{Rep, Type};

    const DEBUG_MODE: bool = false;

    /// Create a Tantalisp instance with prelude loaded. Use ONLY for tests that
    /// exercise prelude functions (map/filter/reduce/range/reverse/append/concat/…)
    /// or prelude-defined macros (defn/when/unless). Loads ~15 defns per call —
    /// ~8x slower than `new_bare()`.
    /// `(inferred-type e)` answers DATA — `{:type "Int" :rep :Native}` — so
    /// this renders it back to the compact `"Int^Native"` spelling the
    /// assertions read in. Reading the two keys separately (rather than
    /// asserting on the printed map) is deliberate: map key ORDER is a
    /// HashMap's to choose, and a test that depends on it is flaky by
    /// construction.
    fn itype(lisp: &mut Tantalisp<'_>, expr: &str) -> String {
        let ty = lisp.eval(&format!("(get (inferred-type {expr}) :type)")).unwrap();
        let rep = lisp.eval(&format!("(get (inferred-type {expr}) :rep)")).unwrap();
        format!("{ty}^{}", rep.trim_start_matches(':'))
    }

    /// Prelude-backed instance for tests — loads `MINIMAL_PRELUDE`, the
    /// measured closure of what these tests use, because the FULL prelude
    /// compile (~7s) dominated the suite's wall clock ~80 times over. A test
    /// that grows a new prelude dependency fails with "Undefined variable" —
    /// add the name to `MINIMAL_PRELUDE` in lib.rs. A test that genuinely
    /// needs the whole prelude (the pprint pair) uses `new_full_lisp()`.
    fn new_lisp() -> Tantalisp<'static> {
        Tantalisp::new_minimal_prelude(DEBUG_MODE, false, false).expect("Tantalisp init failed")
    }

    /// `MINIMAL_PRELUDE` plus the six `import-native` definitions — only the
    /// import-native tests pay for those (see `IMPORT_NATIVE_PRELUDE`).
    fn new_import_native_lisp() -> Tantalisp<'static> {
        let keep: Vec<&str> = crate::MINIMAL_PRELUDE.iter().chain(crate::IMPORT_NATIVE_PRELUDE).copied().collect();
        Tantalisp::new_with_prelude_subset(DEBUG_MODE, false, false, &keep).expect("Tantalisp init failed")
    }

    /// The FULL prelude — slow; only for tests exercising deep-prelude names.
    fn new_full_lisp() -> Tantalisp<'static> {
        Tantalisp::new(DEBUG_MODE, false, false).expect("Tantalisp init failed")
    }

    /// Create a Tantalisp instance WITHOUT the prelude. Default for most tests —
    /// arithmetic, comparisons, if/fn/let/def, list/vector/map/set operations.
    /// Still goes through the One True Path (macro expansion, IR, JIT); just skips
    /// the prelude-load step.
    ///
    /// TODO: explore pre-loading prelude into a template and cloning into each test's
    /// Tantalisp — would let every test use a real stdlib without the current per-test
    /// compilation cost. Requires clonable LLVM Context/Module state; non-trivial.
    fn new_bare() -> Tantalisp<'static> {
        Tantalisp::new_without_prelude(DEBUG_MODE, false, false).expect("Failed Tantalisp::new_without_prelude ")
    }


    /// Compile and evaluate a single expression, assert the display output.
    /// Uses `new_bare()` — most assert_result callers don't need prelude.
    /// Tests that need prelude functions should construct `new_lisp()` inline.
    fn assert_result(source: &str, expected: &str) {
        assert_eq!(new_bare().eval(source).unwrap(), expected, "\n  source: {}", source);
    }

    // ============================================================================
    // Basic Scalar Tests
    // ============================================================================

    #[test]
    fn test_scalar_int_expr() {
        assert_result("42", "42");
    }

    #[test]
    fn test_bool_expr() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("false").unwrap(), "false");
        assert_eq!(lisp.eval("true").unwrap(), "true");
    }

    #[test]
    fn test_nil_literal() {
        assert_result("nil", "nil");
    }

    #[test]
    fn test_nil_in_if() {
        assert_result("(if nil 1 2)", "2");
    }

    #[test]
    fn test_println_returns_nil() {
        assert_result("(println 42)", "nil");
    }

    // ============================================================================
    // Arithmetic Operations
    // ============================================================================

    #[test]
    fn test_integer_math() {
        assert_result("(+ 41 1)", "42");
    }

    #[test]
    fn test_jit_integer_math() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(+ 40 2)").unwrap(), "42");
        assert_eq!(lisp.eval("((fn [x y] (+ x y)) 41 1)").unwrap(), "42");
    }

    #[test]
    fn test_nested_arithmetic() {
        assert_result("(+ (* 4 10) 2)", "42");
    }

    // ============================================================================
    // Comparison Operators
    // ============================================================================

    #[test]
    fn test_eq_operator() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= 1 1)").unwrap(), "true");
        assert_eq!(lisp.eval("(= 1 2)").unwrap(), "false");
    }

    #[test]
    fn test_ne_operator() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(!= 1 2)").unwrap(), "true");
        assert_eq!(lisp.eval("(!= 1 1)").unwrap(), "false");
    }

    #[test]
    fn test_lt_operator() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(< 1 2)").unwrap(), "true");
        assert_eq!(lisp.eval("(< 2 1)").unwrap(), "false");
    }

    #[test]
    fn test_gt_operator() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(> 2 1)").unwrap(), "true");
        assert_eq!(lisp.eval("(> 1 2)").unwrap(), "false");
    }

    #[test]
    fn test_le_operator() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(<= 1 2)").unwrap(), "true");
        assert_eq!(lisp.eval("(<= 1 1)").unwrap(), "true");
        assert_eq!(lisp.eval("(<= 2 1)").unwrap(), "false");
    }

    #[test]
    fn test_ge_operator() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(>= 2 1)").unwrap(), "true");
        assert_eq!(lisp.eval("(>= 1 1)").unwrap(), "true");
        assert_eq!(lisp.eval("(>= 1 2)").unwrap(), "false");
    }

    // ============================================================================
    // Polymorphic Equality (= / !=) over non-int types
    //
    // `=`/`!=` dispatch to runtime_equals for any operand that isn't statically
    // Int. Covers scalars, collections (structural), cross-type, and nesting.
    // ============================================================================

    #[test]
    fn test_eq_int_fast_path() {
        // both operands statically Int -> fast native compare (no runtime_equals)
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= 1 1)").unwrap(), "true");
        assert_eq!(lisp.eval("(= 1 2)").unwrap(), "false");
        assert_eq!(lisp.eval("(!= 1 2)").unwrap(), "true");
        assert_eq!(lisp.eval("(!= 1 1)").unwrap(), "false");
    }

    #[test]
    fn test_eq_keywords() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= :a :a)").unwrap(), "true");
        assert_eq!(lisp.eval("(= :a :b)").unwrap(), "false");
    }

    #[test]
    fn test_eq_strings() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= \"a\" \"a\")").unwrap(), "true");
        assert_eq!(lisp.eval("(= \"a\" \"b\")").unwrap(), "false");
    }

    #[test]
    fn test_eq_symbols() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= 'a 'a)").unwrap(), "true");
        assert_eq!(lisp.eval("(= 'a 'b)").unwrap(), "false");
    }

    #[test]
    fn test_eq_bools() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= true true)").unwrap(), "true");
        assert_eq!(lisp.eval("(= true false)").unwrap(), "false");
        assert_eq!(lisp.eval("(= false false)").unwrap(), "true");
    }

    #[test]
    fn test_eq_nil() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= nil nil)").unwrap(), "true");
    }

    #[test]
    fn test_eq_distinguishes_types() {
        // different tags are never equal (no scalar collisions, nil/false/0 distinct)
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= 'a \"a\")").unwrap(), "false");  // symbol vs string
        assert_eq!(lisp.eval("(= :a \"a\")").unwrap(), "false");  // keyword vs string
        assert_eq!(lisp.eval("(= true 1)").unwrap(), "false");    // bool vs int
        assert_eq!(lisp.eval("(= nil false)").unwrap(), "false"); // nil vs false
        assert_eq!(lisp.eval("(= nil 0)").unwrap(), "false");     // nil vs int
        assert_eq!(lisp.eval("(= :a [1 2 3])").unwrap(), "false"); // keyword vs vector
    }

    #[test]
    fn test_eq_lists() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= (list 1 2 3) (list 1 2 3))").unwrap(), "true");
        assert_eq!(lisp.eval("(= (list 1 2 3) (list 1 9 3))").unwrap(), "false");
        // a prefix of b is not equal (regression guard, both directions)
        assert_eq!(lisp.eval("(= (list 1 2) (list 1 2 3))").unwrap(), "false");
        assert_eq!(lisp.eval("(= (list 1 2 3) (list 1 2))").unwrap(), "false");
    }

    #[test]
    fn test_eq_vectors() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= [1 2 3] [1 2 3])").unwrap(), "true");
        assert_eq!(lisp.eval("(= [1 2 3] [1 2 4])").unwrap(), "false");
        assert_eq!(lisp.eval("(= [1 2 3] [1 2 3 4])").unwrap(), "false"); // length differs
    }

    #[test]
    fn test_eq_sets() {
        // structural, order-independent
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= #{1 2 3} #{3 2 1})").unwrap(), "true");
        assert_eq!(lisp.eval("(= #{1 2} #{1 3})").unwrap(), "false");
    }

    #[test]
    fn test_eq_maps() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= {:a 1 :b 2} {:b 2 :a 1})").unwrap(), "true"); // order-independent
        assert_eq!(lisp.eval("(= {:a 1} {:a 2})").unwrap(), "false");          // differing value
        assert_eq!(lisp.eval("(= {:a 1} {:a 1 :b 2})").unwrap(), "false");     // differing size
    }

    #[test]
    fn test_eq_nested_collections() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= [1 2 3 {:a 1}] [1 2 3 {:a 1}])").unwrap(), "true");
        assert_eq!(lisp.eval("(= [1 2 3 {:a 1}] [1 2 3 {:a 2}])").unwrap(), "false");
        assert_eq!(lisp.eval("(= {:a [1 2]} {:a [1 2]})").unwrap(), "true");
    }

    #[test]
    fn test_eq_across_repl_lines() {
        // operand pulled from a global defined on an earlier line
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(def x :a)").unwrap(), ":a");
        assert_eq!(lisp.eval("(def y 42)").unwrap(), "42");
        assert_eq!(lisp.eval("(= :a x)").unwrap(), "true");
        assert_eq!(lisp.eval("(= :a y)").unwrap(), "false");
    }

    #[test]
    fn test_ne_polymorphic() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(!= :a :b)").unwrap(), "true");
        assert_eq!(lisp.eval("(!= :a :a)").unwrap(), "false");
        assert_eq!(lisp.eval("(!= [1 2] [1 3])").unwrap(), "true");
        assert_eq!(lisp.eval("(!= [1 2] [1 2])").unwrap(), "false");
    }

    // ============================================================================
    // If Expressions
    // ============================================================================

    #[test]
    fn test_if_true_branch() {
        assert_result("(if (= 1 1) 42 1)", "42");
    }

    #[test]
    fn test_if_false_branch() {
        assert_result("(if (= 3 1) 1 42)", "42");
    }

    #[test]
    fn a_literal_if_condition_lowers_only_the_live_branch() {
        let mut lisp = new_bare();
        assert_eq!(itype(&mut lisp, "(if :else 1 nil)"), "Int^Native");
        assert_eq!(itype(&mut lisp, "(if nil nil 2)"), "Int^Native");
        assert_eq!(itype(&mut lisp, "(if \"s\" 1.5 nil)"), "Float^Native");
        assert_eq!(itype(&mut lisp, "(if false nil 0)"), "Int^Native");
        assert_eq!(lisp.eval("(if 0 :zero-is-truthy nil)").unwrap(), ":zero-is-truthy");
        let mut lisp = new_lisp();
        lisp.eval("(defn pick [y by] (cond (< y by) 1 (> y by) 2 :else 3))").unwrap();
        assert_eq!(itype(&mut lisp, "(pick 1 1)"), "Int^Native");
        assert_eq!(lisp.eval("(pick 1 1)").unwrap(), "3");
    }

    #[test]
    fn a_dynamic_call_takes_more_than_four_arguments() {
        let mut lisp = new_bare();
        lisp.eval("(def maybe (fn [x] (if (> x 0) x nil)))").unwrap();
        lisp.eval("(def f5 (fn [a b c d e] (+ a b c d e)))").unwrap();
        lisp.eval("(def f8 (fn [a b c d e g h i] (+ (f5 (maybe a) b c d e) g h i)))").unwrap();
        assert_eq!(lisp.eval("(f5 (maybe 1) 2 3 4 5)").unwrap(), "15");
        assert_eq!(lisp.eval("(f8 (maybe 1) 2 3 4 5 6 7 8)").unwrap(), "36");
    }

    // ============================================================================
    // Global Variables (REPL persistence)
    // ============================================================================

    #[test]
    fn test_repl_global_variables() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(def x 42)").unwrap(), "42");
        assert_eq!(lisp.eval("x").unwrap(), "42");
    }

    #[test]
    fn test_repl_int_math_with_globals() {
        assert_result("(def x 40) (+ x 2)", "42");
    }

    #[test]
    fn test_repl_lambda_with_globals() {
        assert_result("(def x 40) (def f (fn [y] (* y 10))) (f (+ 2 x))", "420");
    }

    #[test]
    fn test_repl_inc_fn_def_should_work() {
        assert_result("(def inc (fn [x] (+ x 1)))", "#<lambda>");
    }

    /// Step 3/4 gate (numeric tower): an *uncalled* two-param arithmetic def
    /// must compile via the generic path and produce a lambda without panicking.
    /// Both params are constrained only by `+`, so backward inference should NOT
    /// emit a specialized clone for the uncalled def (verified via --print-ir:
    /// `f` stays `(Any, Any) -> BoxedLispVal`, no `(Int,Int)->Int` clone).
    /// Once `+` requires `Numeric` (Step 4), the params solve to the abstract
    /// `Numeric`, which `is_concrete()` excludes — so the no-clone outcome is
    /// preserved, just for the "right" reason.
    #[test]
    fn test_uncalled_binary_arith_def_compiles_generically() {
        assert_result("(def f (fn [x y] (+ x y)))", "#<lambda>");
    }

    #[test]
    fn test_repl_inc_fn_def_and_call_should_work_across_repl_lines_if_first_line_made_a_call() {
        let mut lisp = new_bare();
        lisp.eval("(def inc (fn [x] (+ x 1)))").expect("def failed");
        assert_eq!(lisp.eval("(inc 1)").unwrap(), "2");
    }

    #[test]
    fn test_repl_multiple_functions_work_across_repl_lines() {
        let mut lisp = new_bare();
        lisp.eval("(def inc (fn [x] (+ x 1)))").expect("def inc failed");
        lisp.eval("(def dec (fn [x] (- x 1)))").expect("def dec failed");
        assert_eq!(lisp.eval("(dec 43)").unwrap(), "42");
        assert_eq!(lisp.eval("(inc 1)").unwrap(), "2");
        assert_eq!(lisp.eval("(dec (inc 2))").unwrap(), "2");
    }

    #[test]
    fn test_repl_inc_fn_def_and_call_should_work_across_repl_lines() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(def inc (fn [x] (+ x 1)))").unwrap(), "#<lambda>");
        assert_eq!(lisp.eval("(inc 1)").unwrap(), "2");
    }

    // ============================================================================
    // Lambda and Recursion
    // ============================================================================

    #[test]
    fn test_single_line_fibonacci_recursive() {
        assert_result(
            "(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2)))))) (fib 5)",
            "8",
        );
    }

    #[test]
    fn test_single_line_fibonacci_non_recursive() {
        assert_result(
            "(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2)))))) (fib 1)",
            "1",
        );
    }

    #[test]
    fn test_fibonacci_recursive_single_step() {
        let mut lisp = new_bare();
        lisp.eval("(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2))))))")
            .expect("def fib failed");
        assert_eq!(lisp.eval("(fib 1)").unwrap(), "1");
    }

    #[test]
    fn test_fibonacci_recursive() {
        let mut lisp = new_bare();
        lisp.eval("(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2))))))")
            .expect("def fib failed");
        assert_eq!(lisp.eval("(fib 1)").unwrap(), "1");
        assert_eq!(lisp.eval("(fib 2)").unwrap(), "2");
        assert_eq!(lisp.eval("(fib 5)").unwrap(), "8");
        assert_eq!(lisp.eval("(fib 10)").unwrap(), "89");
    }

    #[test]
    fn test_fibonacci_recursive_float() {
        // Two bugs, both hit by the same one-liner (2026-08-07):
        //
        // 1. `lisp_val_to_sexpr` had no TAG_FLOAT arm, so any macro whose
        //    expansion carries a float literal (here `defn`, whose body round-trips
        //    through the runtime) died with "unsupported tag 11".
        // 2. `Add.result_type([Bottom, Bottom])` answered Int instead of ⊥, so
        //    F(⊥) of this body pinned the recursive branch to Int while the base
        //    case returned the Float param — the phi then failed LLVM verification
        //    ("PHI node operands are not the same type as the result").
        let mut lisp = new_lisp();
        lisp.eval("(defn fibf [x] (if (< x 2.0) x (+ (fibf (- x 1.0)) (fibf (- x 2.0)))))")
            .expect("defn fibf failed");
        assert_eq!(lisp.eval("(fibf 1.0)").unwrap(), "1.0");
        assert_eq!(lisp.eval("(fibf 10.0)").unwrap(), "55.0");
    }

    // ============================================================================
    // Truthy/Falsy Semantics
    // ============================================================================

    #[test]
    fn test_truthy_nil_is_falsy() {
        // nil is falsy; `'()` is NOT nil since phase 2 — it is the empty
        // LIST, and a list is truthy (§3.2). `(seq '())` is how you ask.
        assert_result("(if nil 1 2)", "2");
        assert_result("(if '() 1 2)", "1");
        assert_result("(if (empty? '()) 2 1)", "2");
    }

    #[test]
    fn test_truthy_false_is_falsy() {
        assert_result("(if false 1 2)", "2");
    }

    #[test]
    fn test_truthy_true_is_truthy() {
        assert_result("(if true 1 2)", "1");
    }

    #[test]
    fn test_truthy_integer_is_truthy() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(if 0 1 2)").unwrap(), "1");
        assert_eq!(lisp.eval("(if 42 1 2)").unwrap(), "1");
    }

    #[test]
    fn test_truthy_list_is_truthy() {
        assert_result("(if (list 1 2) 42 99)", "42");
    }

    #[test]
    fn test_truthy_lambda_is_truthy() {
        assert_result("(if (fn [x] x) 1 2)", "1");
    }

    #[test]
    fn test_truthy_comparison_result() {
        assert_result("(if (= 1 1) 42 99)", "42");
    }

    // ============================================================================
    // Do (multi-expression sequencing)
    // ============================================================================

    #[test]
    fn test_do_returns_last() {
        assert_result("(do 1 2 3)", "3");
    }

    #[test]
    fn test_do_single_expr() {
        assert_result("(do 42)", "42");
    }

    #[test]
    fn test_do_with_expressions() {
        assert_result("(do (+ 1 2) (+ 3 4) (+ 5 6))", "11");
    }

    #[test]
    fn test_do_empty() {
        assert_result("(do)", "nil");
    }

    #[test]
    fn test_do_in_if_branch() {
        assert_result("(if true (do 1 2 42) 0)", "42");
    }

    #[test]
    fn test_do_in_if_else() {
        assert_result("(if false (do 1 2) (do 3 4 99))", "99");
    }

    #[test]
    fn test_do_with_def() {
        assert_result("(do (def x 10) (def y 20) (+ x y))", "30");
    }

    #[test]
    fn test_do_nested() {
        assert_result("(do (do 1 2) (do 3 4))", "4");
    }

    // ============================================================================
    // Multi-body fn
    // ============================================================================

    #[test]
    fn test_fn_multi_body_returns_last() {
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x] (+ x 1) (+ x 2)))").expect("def failed");
        assert_eq!(lisp.eval("(f 10)").unwrap(), "12");
    }

    #[test]
    fn test_fn_multi_body_with_def() {
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [] (def a 10) (def b 20) (+ a b)))").expect("def failed");
        assert_eq!(lisp.eval("(f)").unwrap(), "30");
    }

    #[test]
    fn test_fn_single_body_still_works() {
        // Regression: single-body fn must still work
        let mut lisp = new_bare();
        lisp.eval("(def inc (fn [x] (+ x 1)))").expect("def failed");
        assert_eq!(lisp.eval("(inc 41)").unwrap(), "42");
    }

    #[test]
    fn test_fn_multi_body_inline_call() {
        // Call multi-body lambda directly without def
        assert_result("((fn [x] (+ x 1) (+ x 2) (+ x 3)) 10)", "13");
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
        assert_result("(list 1 2 3)", "(1 2 3)");
    }

    #[test]
    fn test_nested_list_fn() {
        assert_result("(list 1 (list 2 3) 4)", "(1 (2 3) 4)");
    }

    #[test]
    fn test_list_head() {
        assert_result("(car (list 1 2 3))", "1");
    }

    #[test]
    fn test_list_tail() {
        assert_result("(cdr (list 1 2 3))", "(2 3)");
    }

    #[test]
    fn test_list_cons() {
        assert_result("(cons 1 (list 2 3))", "(1 2 3)");
    }

    #[test]
    fn test_cons_onto_nil() {
        assert_result("(cons 1 '())", "(1)");
    }

    #[test]
    fn test_quoted_empty_list() {
        // Phase 2 reversed the early `'()`-is-nil call: `'()` is the empty
        // LIST now, distinct from nil and truthy.
        assert_result("'()", "()");
        assert_result("(= '() nil)", "false");
        assert_result("(list? '())", "true");
    }

    #[test]
    fn test_phi_node_dominance_in_filter() {
        // Regression: this filter definition creates a phi node in the outer merge block
        // where one branch returns a BoxedLispVal (recursive call) and the other returns
        // a List (nil). The ref-count optimizer used to try to "release %nil" in the merge
        // block, but %nil is only defined in bb_else — violating dominance on bb_then.
        // Defines its own `filter` — no prelude needed.
        new_bare()
            .eval(
                "(def filter (fn [pred lst] \
                   (if lst \
                     (if (pred (car lst)) \
                       (cons (car lst) (filter pred (cdr lst))) \
                       (filter pred (cdr lst))) \
                     '())))",
            )
            .expect("filter definition failed — phi dominance violation");
    }

    #[test]
    fn test_load_prelude() {
        let _lisp = new_lisp();
    }

    #[test]
    fn test_prelude_length() {
        assert_eq!(new_lisp().eval("(length (list 1 2 3))").unwrap(), "3");
    }

    #[test]
    fn test_prelude_any() {
        assert_eq!(new_lisp().eval("(any (fn [x] (> x 3)) (list 1 2 3 4 5))").unwrap(), "true");
    }

    #[test]
    fn test_prelude_all() {
        assert_eq!(new_lisp().eval("(all (fn [x] (> x 0)) (list 1 2 3))").unwrap(), "true");
    }

    #[test]
    fn test_prelude_map() {
        assert_eq!(new_lisp().eval("(length (map (fn [x] (* x 2)) (list 1 2 3)))").unwrap(), "3");
    }

    #[test]
    fn test_prelude_filter() {
        assert_eq!(new_lisp().eval("(length (filter (fn [x] (> x 2)) (list 1 2 3 4 5)))").unwrap(), "3");
    }

    // The prelude HOFs take `(seq coll)` at the boundary because `(if coll ...)`
    // is a valid emptiness test for LISTS only — the empty list *is* nil, which
    // is falsy, whereas `[]`/`{}`/`#{}` are ordinary TRUTHY objects. With the old
    // guard the loop body ran on an empty vector and called `(first [])` => nil:
    // `(map f [])` returned `(nil)` and `(sum [])` trapped in the unbox. `seq`
    // maps every empty container to nil, so one guard is correct for all of them.
    #[test]
    fn test_prelude_hofs_on_empty_vector() {
        let mut l = new_lisp();
        assert_eq!(l.eval("(count (map (fn [x] x) []))").unwrap(), "0");
        assert_eq!(l.eval("(count (filter (fn [x] true) []))").unwrap(), "0");
        assert_eq!(l.eval("(reduce + 0 [])").unwrap(), "0");
        assert_eq!(l.eval("(sum [])").unwrap(), "0");
        assert_eq!(l.eval("(count (reverse []))").unwrap(), "0");
        assert_eq!(l.eval("(count (take 2 []))").unwrap(), "0");
        assert_eq!(l.eval("(count (drop 1 []))").unwrap(), "0");
        // `any` on an empty collection is false, and neither predicate is ever
        // called — the old guard invoked `pred` on nil.
        assert_eq!(l.eval("(any (fn [x] true) [])").unwrap(), "false");
        assert_eq!(l.eval("(all (fn [x] true) [])").unwrap(), "true");
    }

    #[test]
    fn test_prelude_hofs_on_empty_map_and_set() {
        let mut l = new_lisp();
        assert_eq!(l.eval("(count (map (fn [x] x) {}))").unwrap(), "0");
        assert_eq!(l.eval("(count (map (fn [x] x) #{}))").unwrap(), "0");
        assert_eq!(l.eval("(sum #{})").unwrap(), "0");
        assert_eq!(l.eval("(count (filter (fn [x] true) {}))").unwrap(), "0");
    }

    #[test]
    fn test_prelude_hofs_accept_any_collection() {
        // The point of seq'ing at the boundary: one implementation, every
        // container. Results are seqs (lists) — `map` conses its output.
        let mut l = new_lisp();
        assert_eq!(l.eval("(sum [1 2 3])").unwrap(), "6");
        assert_eq!(l.eval("(sum (list 1 2 3))").unwrap(), "6");
        assert_eq!(l.eval("(sum #{1 2 3})").unwrap(), "6");
        assert_eq!(l.eval("(map (fn [x] (* x 2)) [1 2 3])").unwrap(), "(2 4 6)");
        assert_eq!(l.eval("(reverse [1 2 3])").unwrap(), "(3 2 1)");
        assert_eq!(l.eval("(count (take 2 [1 2 3]))").unwrap(), "2");
        assert_eq!(l.eval("(any (fn [x] (> x 2)) [1 2 3])").unwrap(), "true");
        assert_eq!(l.eval("(all (fn [x] (> x 0)) [1 2 3])").unwrap(), "true");
    }

    #[test]
    fn test_prelude_append_seqs_both_arguments() {
        // `cons` requires a List tail, so returning a raw `ys` vector would make
        // the caller's `(cons x ys)` fail with "ListCons expects type List".
        let mut l = new_lisp();
        assert_eq!(l.eval("(append [1] [2])").unwrap(), "(1 2)");
        assert_eq!(l.eval("(append [] [1])").unwrap(), "(1)");
        assert_eq!(l.eval("(append [1] [])").unwrap(), "(1)");
        assert_eq!(l.eval("(append (list 1) [2])").unwrap(), "(1 2)");
    }

    #[test]
    fn test_prelude_reduce_sum() {
        // `sum` passes `+` as a first-class value to `reduce`. Works via primop
        // eta-expansion in lower_get_var.
        assert_eq!(new_lisp().eval("(sum (list 1 2 3 4 5))").unwrap(), "15");
    }

    #[test]
    fn test_primop_eta_reduce_plus() {
        // Direct test: `+` flowing as a value to reduce.
        assert_eq!(new_lisp().eval("(reduce + 0 (list 1 2 3))").unwrap(), "6");
    }

    #[test]
    fn test_float_arithmetic_and_division_split() {
        let mut t = new_lisp();
        assert_eq!(t.eval("(+ 1.5 2.5)").unwrap(), "4.0");
        assert_eq!(t.eval("(/ 7 2)").unwrap(), "3");      // Int division truncates
        assert_eq!(t.eval("(/ 7.0 2)").unwrap(), "3.5");  // Float division is true division
        assert_eq!(t.eval("(+ 1 2.5)").unwrap(), "3.5");  // Int operand promotes (Coerce)
        assert_eq!(t.eval("(< 1 2.5)").unwrap(), "true"); // mixed compare promotes
    }

    #[test]
    fn test_float_equality_semantics() {
        let mut t = new_lisp();
        assert_eq!(t.eval("(= 2.0 2.0)").unwrap(), "true");
        assert_eq!(t.eval("(= 2 2.0)").unwrap(), "false");        // Clojure cross-tag rule
        assert_eq!(t.eval("(= (/ 0.0 0.0) (/ 0.0 0.0))").unwrap(), "false"); // NaN != NaN
    }

    // ===== Char (SP0) =====

    #[test]
    fn test_char_literals_display_and_equality() {
        let mut t = new_bare();
        assert_eq!(t.eval(r"\a").unwrap(), r"\a");
        assert_eq!(t.eval(r"\newline").unwrap(), r"\newline");
        assert_eq!(t.eval(r"\space").unwrap(), r"\space");
        assert_eq!(t.eval(r"(= \a \a)").unwrap(), "true");
        assert_eq!(t.eval(r"(= \a \b)").unwrap(), "false");
        // Cross-tag: a char is never equal to its code point (Clojure rule,
        // same shape as (= true 1) => false).
        assert_eq!(t.eval(r"(= \a 97)").unwrap(), "false");
        assert_eq!(t.eval(r#"(= \a "a")"#).unwrap(), "false");
    }

    #[test]
    fn test_char_predicate_distinguishes_native_int() {
        // The emit_type_pred landmine: native Char and Int are both i64 in
        // LLVM, so the predicate must consult the STATIC type, not the value
        // kind. Before the fix (char? 97) and (int? \a) would both be wrong.
        let mut t = new_bare();
        assert_eq!(t.eval(r"(char? \a)").unwrap(), "true");
        assert_eq!(t.eval(r"(char? 97)").unwrap(), "false");
        assert_eq!(t.eval(r"(int? \a)").unwrap(), "false");
        assert_eq!(t.eval(r"(int? 97)").unwrap(), "true");
        assert_eq!(t.eval(r"(number? \a)").unwrap(), "false",
            "Char stays outside the numeric tower");
    }

    #[test]
    fn test_char_is_truthy_and_annotatable() {
        let mut t = new_bare();
        assert_eq!(t.eval(r"(if \a 1 2)").unwrap(), "1");
        // Char registers as a ground type: annotations resolve it.
        assert_eq!(t.eval(r"(let [c@Char \x] (if (= c \x) 5 6))").unwrap(), "5");
    }

    #[test]
    fn test_chars_as_map_and_set_keys() {
        // The new MapKey::Char capability (Float deliberately has no MapKey —
        // chars do).
        let mut t = new_bare();
        assert_eq!(t.eval(r"(get {\a 10 \b 20} \b)").unwrap(), "20");
        assert_eq!(t.eval(r"(contains? {\a 10} \a)").unwrap(), "true");
        assert_eq!(t.eval(r"(contains? {\a 10} \c)").unwrap(), "false");
        assert_eq!(t.eval(r"(contains? #{\a \b} \a)").unwrap(), "true");
        assert_eq!(t.eval(r"(count (assoc {\a 1} \b 2))").unwrap(), "2");
        // Char keys are distinct from their code points.
        assert_eq!(t.eval(r"(get {\a 10 97 20} 97)").unwrap(), "20");
        // Same relic class, other native scalars: a native Bool key must box
        // as Bool, not ride the old box_int fallback.
        assert_eq!(t.eval(r"(get {true 1 false 0} false)").unwrap(), "0");
    }

    #[test]
    fn test_char_through_hof_runtime_dispatch() {
        // TAG_CHAR -> Type::Char in runtime-specialization keys; the clone's
        // native-char param boxes back correctly for the list result.
        let mut t = new_lisp();
        t.eval(r"(def keep-a (fn [c] (if (= c \a) 1 0)))").unwrap();
        assert_eq!(t.eval(r"(map keep-a (list \a \b \a))").unwrap(), "(1 0 1)");
    }

    #[test]
    fn test_float_specialization_distinct_clones() {
        // Same def specializes per concrete numeric type (the SpecKey free lunch).
        let mut t = new_lisp();
        t.eval("(def addf (fn [x y] (+ x y)))").unwrap();
        assert_eq!(t.eval("(addf 1 2)").unwrap(), "3");
        assert_eq!(t.eval("(addf 1.5 2.5)").unwrap(), "4.0");
    }

    #[test]
    fn test_float_map_with_float_lambda() {
        assert_eq!(new_lisp().eval("(map (fn [x] (* x 2.0)) (list 1.5 2.5))").unwrap(),
            "(3.0 5.0)");
    }

    #[test]
    fn test_float_reduce_eta_plus() {
        // The numeric-tower roadmap target: a Float accumulator threads through
        // reduce's specialization chain (result_type promotes [Float, Boxed] to
        // Float; the boxed element side unboxes via tag-checked unbox_float).
        assert_eq!(new_lisp().eval("(reduce + 0.0 (list 1.5 2.5))").unwrap(), "4.0");
    }

    #[test]
    fn test_float_reduce_mixed_int_elements_specializes() {
        // Float acc + boxed Int elements: the indirect call inside reduce
        // dispatches on runtime tags [FLOAT, INT] and Int elements are
        // promoted to Float.
        assert_eq!(new_lisp().eval("(reduce + 0.0 (list 1 2 3))").unwrap(), "6.0");
    }

    #[test]
    fn test_primop_eta_reduce_mul() {
        // Same for `*` — ensures wrapper-per-op is cached correctly.
        assert_eq!(new_lisp().eval("(reduce * 1 (list 1 2 3 4))").unwrap(), "24");
    }

    #[test]
    fn test_primop_eta_sum_of_range() {
        // End-to-end: sum uses reduce+, range produces the list. The canonical
        // smoke test for the primop-as-value fix.
        assert_eq!(new_lisp().eval("(sum (range 11))").unwrap(), "55");
    }

    #[test]
    fn test_primop_eta_in_lambda_predicate() {
        // Wrap a primop in a lambda when the HOF's callback arity differs from
        // the primop's canonical arity. Clojure's `>` is variadic-from-1 so
        // `(filter > xs)` works there, but tantalisp's primop wrapper is fixed
        // binary — passing `>` bare to `filter` fails LLVM arity check.
        // Workaround: lambda. Future work: variadic or arity-adaptive wrappers.
        assert_eq!(
            new_lisp().eval("(filter (fn [x] (> x 2)) (list 3 5 1 7))").unwrap(),
            "(3 5 7)",
        );
    }

    #[test]
    fn test_prelude_range() {
        assert_eq!(new_lisp().eval("(length (range 5))").unwrap(), "5");
    }

    #[test]
    fn test_prelude_reverse() {
        assert_eq!(new_lisp().eval("(reverse (list 1 2 3))").unwrap(), "(3 2 1)");
    }

    #[test]
    fn test_prelude_reverse_single() {
        assert_eq!(new_lisp().eval("(reverse (list 1))").unwrap(), "(1)");
    }

    // `concat` is Operator::ListConcat, an n-ARY PrimOp — not a prelude
    // function. The prelude used to define a single-arg `(concat colls)` too,
    // which `parse_primop` silently shadowed; it was dead code and is gone.
    #[test]
    fn test_primop_concat() {
        assert_eq!(new_lisp().eval("(concat (list 1 2) (list 3 4) (list 5))").unwrap(), "(1 2 3 4 5)");
    }

    #[test]
    fn concat_walks_vectors_and_rejects_what_it_cannot_walk() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(concat (list 1) [2 3])").unwrap(), "(1 2 3)");
        assert_eq!(lisp.eval("(concat [1 2] (list 3) [])").unwrap(), "(1 2 3)");
        // a string, a map and a set contribute the elements of their seq
        assert_eq!(lisp.eval("(concat (list 1) \"ab\")").unwrap(), r"(1 \a \b)");
        assert_eq!(lisp.eval("(concat #{7} {:k 1})").unwrap(), "(7 [:k 1])");
        let err = lisp.eval("(concat (list 1) 5)").unwrap_err().to_string();
        assert!(err.contains("concat") && err.contains("found Int"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn test_primop_concat_empty() {
        // `()`, not nil — and the same VALUE as `'()`, which is what
        // `is_list_end` and the builders now guarantee.
        assert_eq!(new_lisp().eval("(concat '())").unwrap(), "()");
        assert_eq!(new_lisp().eval("(= (concat '()) '())").unwrap(), "true");
    }

    #[test]
    fn test_fn_not_corrupted_after_map_monomorphization() {
        // Regression: (map inc ...) was narrowing inc's global type from (Any)->Int
        // to (BoxedLispVal)->Int, causing subsequent (inc 2) to fail with
        // "parameter 0 incompatible types"
        let mut lisp = new_lisp();
        lisp.eval("(def inc (fn [x] (+ x 1)))").expect("def inc failed");
        lisp.eval("(map inc (range 5))").expect("map inc failed");
        assert_eq!(lisp.eval("(inc 2)").unwrap(), "3");
    }

    #[test]
    fn test_hof_different_fn_args_get_separate_clones() {
        // Regression: specialization_cache key didn't include param_fn_ids,
        // so (map dec ...) and (map inc ...) reused the same clone — the second
        // call would silently use the first function's body.
        let mut lisp = new_lisp();
        lisp.eval("(def dec (fn [x] (- x 1)))").expect("def dec failed");
        lisp.eval("(def inc (fn [x] (+ x 1)))").expect("def inc failed");
        assert_eq!(lisp.eval("(map dec (list 10 20 30))").unwrap(), "(9 19 29)");
        assert_eq!(lisp.eval("(map inc (list 10 20 30))").unwrap(), "(11 21 31)");
    }

    // ============================================================================
    // Indirect calls — function identity lost at compile time
    // These test the emit_call indirect path (not DirectCall via monomorphization)
    // ============================================================================

    #[test]
    fn test_indirect_call_phi_selects_function() {
        // Function identity lost through phi node:
        // (if cond inc dec) merges two function identities
        assert_result(
            "(def inc (fn [x] (+ x 1))) \
             (def dec (fn [x] (- x 1))) \
             (def f (if true inc dec)) \
             (f 10)",
            "11",
        );
    }

    #[test]
    fn test_indirect_call_phi_selects_other_branch() {
        assert_result(
            "(def inc (fn [x] (+ x 1))) \
             (def dec (fn [x] (- x 1))) \
             (def f (if false inc dec)) \
             (f 10)",
            "9",
        );
    }

    #[test]
    fn test_indirect_call_function_returned_from_function() {
        // Function returned from another function — identity lost
        assert_result(
            "(def make-adder (fn [n] (fn [x] (+ x n)))) \
             (def add5 (make-adder 5)) \
             (add5 10)",
            "15",
        );
    }

    #[test]
    fn test_indirect_call_cross_line() {
        let mut lisp = new_bare();
        lisp.eval("(def inc (fn [x] (+ x 1)))").expect("def inc failed");
        lisp.eval("(def apply-fn (fn [f x] (f x)))").expect("def apply-fn failed");
        assert_eq!(lisp.eval("(apply-fn inc 41)").unwrap(), "42");
    }

    #[test]
    fn test_dispatch_cache_populated_on_indirect_call() {
        // Codegen-internals test: pokes at codegen.dispatch_cache after execution.
        // Runtime specialization reaches the compiler through the Tantalisp
        // back-pointer, so this must run inside a real Tantalisp — the Backend
        // enum lets us reach the codegen internals afterwards.
        let mut lisp = new_bare();
        let result = lisp.eval(
            "(def inc (fn [x] (+ x 1))) \
             (def dec (fn [x] (- x 1))) \
             (def pick (fn [flag] (if flag inc dec))) \
             ((pick true) 41)"
        );
        assert!(result.is_ok(), "dispatch cache test failed: {:?}", result.err());
        assert_eq!(result.unwrap(), "42");

        // The dispatch cache should have an entry after the indirect call
        let crate::Backend::Jit { codegen, .. } = &lisp.backend else {
            panic!("expected JIT backend");
        };
        let cache = unsafe { &*codegen.dispatch_cache };
        assert!(!cache.cache.is_empty(), "dispatch cache should be populated after indirect call");
    }

    #[test]
    fn test_runtime_specialization_compiles_on_demand() {
        // Functions are NOT pre-compiled as all-Any. The runtime_specialize_and_call
        // callback compiles them lazily on first indirect call.
        assert_result(
            "(def double (fn [x] (* x 2))) \
             (def apply-fn (fn [f x] (f x))) \
             (apply-fn double 21)",
            "42",
        );
    }

    #[test]
    fn test_closure_captures_not_freed_on_repeated_calls() {
        // Regression: LoadCapture results were being released by the refcount
        // optimizer, decrementing captured values on every call. After enough
        // calls, the captured value's refcount hit zero and was freed.
        assert_result(
            "(def comp (fn [f g] (fn [x] (f (g x))))) \
             (def inc (fn [x] (+ x 1))) \
             (def double-inc (comp inc inc)) \
             (double-inc (double-inc (double-inc 0)))",
            "6",
        );
    }

    // ============================================================================
    // Vector Tests
    // ============================================================================

    #[test]
    fn test_vector_literal() {
        assert_result("[1 2 3]", "[1 2 3]");
    }

    #[test]
    fn test_vector_empty() {
        assert_result("[]", "[]");
    }

    #[test]
    fn test_vector_nth() {
        assert_result("(nth [10 20 30] 1)", "20");
    }

    #[test]
    fn test_vector_count() {
        assert_result("(count [1 2 3 4 5])", "5");
    }

    #[test]
    fn test_vector_assoc() {
        assert_result("(assoc [1 2 3] 0 99)", "[99 2 3]");
    }

    #[test]
    fn test_vector_conj() {
        assert_result("(conj [1 2 3] 4)", "[1 2 3 4]");
    }

    // ============================================================================
    // Map Tests
    // ============================================================================

    #[test]
    fn test_map_literal() {
        // Map ordering is not guaranteed, so check structure + contents
        let s = new_bare().eval("{1 2 3 4}").unwrap();
        assert!(s.starts_with("{") && s.ends_with("}"));
        assert!(s.contains("1 2"));
        assert!(s.contains("3 4"));
    }

    #[test]
    fn test_map_get() {
        assert_result("(get {1 10 2 20 3 30} 2)", "20");
    }

    #[test]
    fn test_map_assoc() {
        assert_result("(get (assoc {1 10} 2 20) 2)", "20");
    }

    #[test]
    fn test_map_contains() {
        assert_result("(contains? {1 10 2 20} 1)", "true");
    }

    #[test]
    fn test_map_contains_missing() {
        assert_result("(contains? {1 10 2 20} 99)", "false");
    }

    #[test]
    fn test_map_count() {
        assert_result("(count {1 10 2 20 3 30})", "3");
    }

    // ============================================================================
    // Set Tests
    // ============================================================================

    #[test]
    fn test_set_literal() {
        let s = new_bare().eval("#{1 2 3}").unwrap();
        assert!(s.starts_with("#{") && s.ends_with("}"));
        assert!(s.contains("1"));
        assert!(s.contains("2"));
        assert!(s.contains("3"));
    }

    #[test]
    fn test_set_contains() {
        assert_result("(contains? #{1 2 3} 2)", "true");
    }

    #[test]
    fn test_set_contains_missing() {
        assert_result("(contains? #{1 2 3} 99)", "false");
    }

    #[test]
    fn test_set_count() {
        assert_result("(count #{1 2 3 4})", "4");
    }

    // =====================================================================
    // Polymorphic collection tests
    // =====================================================================

    #[test]
    fn test_poly_count_list() {
        assert_result("(count (list 1 2 3))", "3");
    }

    #[test]
    fn test_poly_count_string() {
        assert_result("(count \"hello\")", "5");
    }

    #[test]
    fn test_poly_count_nil() {
        assert_result("(count '())", "0");
    }

    #[test]
    fn test_poly_first_vector() {
        assert_result("(first [10 20 30])", "10");
    }

    #[test]
    fn test_poly_first_list() {
        assert_result("(first (list 10 20 30))", "10");
    }

    #[test]
    fn test_poly_rest_vector() {
        // rest PRESERVES the container (the poly_* contract) — `imbl::Vector`
        // is an RRB tree, so skip(1) is O(log n) with structural sharing and
        // costs strictly less than materializing n-1 cons cells.
        assert_result("(rest [10 20 30])", "[20 30]");
        // ...down to the last element, where it now returns the EMPTY vector
        // rather than nil (§3.2). That reasoning — "`[]` here would never
        // terminate, because only nil/:false are falsy" — is exactly what
        // phase 2 addressed: the loop guard moved to `(seq coll)`, which
        // answers nil on empty, so `rest` no longer has to lie to terminate.
        assert_result("(rest [10])", "[]");
        assert_result("(empty? (rest [10]))", "true");
        assert_result("(rest [])", "[]"); // total: even an empty receiver
        // `seq` remains the explicit conversion to a list.
        assert_result("(seq [10 20 30])", "(10 20 30)");
    }

    #[test]
    fn test_poly_rest_preserves_map_and_set() {
        // Same contract for the unordered containers: `rest` drops whatever
        // `first` would have returned (both use iter().next()) via an O(log n)
        // hash-trie remove, and the container type survives.
        assert_result("(count (rest {1 2 3 4}))", "1");
        assert_result("(map? (rest {1 2 3 4}))", "true");
        assert_result("(count (rest #{1 2 3}))", "2");
        assert_result("(set? (rest #{1 2 3}))", "true");
    }

    #[test]
    fn test_poly_get_vector() {
        assert_result("(get [10 20 30] 1)", "20");
    }

    #[test]
    fn test_poly_get_map() {
        assert_result("(get {1 10 2 20} 2)", "20");
    }

    #[test]
    fn test_poly_get_set() {
        assert_result("(get #{1 2 3} 2)", "2");
    }

    #[test]
    fn test_poly_nth_list() {
        assert_result("(nth (list 10 20 30) 2)", "30");
    }

    #[test]
    fn test_poly_conj_vector() {
        assert_result("(conj [1 2 3] 4)", "[1 2 3 4]");
    }

    #[test]
    fn test_poly_conj_list() {
        assert_result("(conj (list 1 2 3) 0)", "(0 1 2 3)");
    }

    #[test]
    fn test_poly_conj_set() {
        // Set order is non-deterministic
        let s = new_bare().eval("(conj #{1 2} 3)").unwrap();
        assert!(s.starts_with("#{") && s.ends_with("}"), "expected set, got: {}", s);
    }

    #[test]
    fn test_poly_assoc_vector() {
        assert_result("(assoc [1 2 3] 0 99)", "[99 2 3]");
    }

    #[test]
    fn test_poly_assoc_map() {
        let s = new_bare().eval("(assoc {1 10} 2 20)").unwrap();
        assert!(s.contains("1 10") && s.contains("2 20"), "expected both entries, got: {}", s);
    }

    #[test]
    fn test_poly_contains_vector() {
        assert_result("(contains? [10 20 30] 1)", "true");
    }

    #[test]
    fn test_poly_contains_map() {
        assert_result("(contains? {1 10 2 20} 2)", "true");
    }

    #[test]
    fn test_poly_empty_nil() {
        assert_result("(empty? '())", "true");
    }

    #[test]
    fn test_poly_empty_vector() {
        assert_result("(empty? [])", "true");
    }

    #[test]
    fn test_poly_empty_nonempty() {
        assert_result("(empty? [1 2 3])", "false");
    }

    #[test]
    fn test_empty_q_answers_in_a_native_bool_rep() {
        // `empty?` is the guard of EVERY seq walk, so a boxed answer is one
        // allocation per iteration. `runtime_poly_empty_q` returns a raw i64
        // for that reason and always said so; `Operator::dest_rep` said
        // `Boxed` anyway and the emission arm boxed the compare result back
        // up. Four statements about one boundary, agreeing in pairs and
        // contradicting across — the exact shape one-abi-source-of-truth.md
        // exists to remove, and it survived the commit named after it.
        //
        // This test pins the REP, not just the answer, because the answer was
        // right under both settings. Instance 5 reverted the native rep on a
        // report that it corrupted dynamic dispatch; the §6 experiment ran
        // every reading of that change at this commit AND at f714426, and
        // none reproduces — see §6.1 for the configurations tried.
        let mut lisp = new_bare();
        assert_eq!(itype(&mut lisp, "(empty? [])"), "Bool^Native");
        assert_eq!(itype(&mut lisp, "(empty? (seq [1]))"), "Bool^Native",
            "the dispatched receiver answers in the same rep as the builtin one");
    }

    #[test]
    fn test_a_native_empty_q_dest_is_reboxed_where_a_ptr_is_required() {
        // The other half of the native rep: every position that needs a
        // LispVal ptr has to box the i1 back. These are the seams that would
        // silently take a raw i1 as a pointer if the rep were not read —
        // collection element, ptr-ABI return, first-class value, and a phi
        // against a native Int and against a boxed value.
        let mut lisp = new_lisp(); // map/not need the prelude
        assert_eq!(lisp.eval("(list (empty? []) (empty? [1]))").unwrap(), "(true false)");
        lisp.eval("(def f (fn [c] (empty? c)))").unwrap();
        assert_eq!(lisp.eval("(f [])").unwrap(), "true");
        assert_eq!(lisp.eval("(map empty? (list [] [1] (list)))").unwrap(), "(true false true)");
        lisp.eval("(def g (fn [c] (if (empty? c) 0 1)))").unwrap();
        assert_eq!(lisp.eval("(list (g []) (g [1]))").unwrap(), "(0 1)",
            "phi against a native Int");
        lisp.eval("(def h (fn [c] (if (empty? c) :e (first c))))").unwrap();
        assert_eq!(lisp.eval("(list (h []) (h [7]))").unwrap(), "(:e 7)",
            "phi against a boxed value");
        assert_eq!(lisp.eval("(not (empty? [1]))").unwrap(), "true");
    }

    #[test]
    fn test_poly_seq_vector() {
        assert_result("(seq [10 20 30])", "(10 20 30)");
    }

    #[test]
    fn test_poly_seq_empty() {
        // Total: the empty seq, not nil. `empty?` is how you ask.
        assert_result("(seq [])", "()");
        assert_result("(empty? (seq []))", "true");
    }

    // =====================================================================
    // Collection truthiness / iteration edge cases
    // =====================================================================

    // These three walked a collection with `(if c … (rest c))` and terminated
    // because `rest` answered nil on exhaustion. Phase 2 made `rest` TOTAL —
    // it answers the receiver's own empty value, and `{}`/`[]`/`#{}` are all
    // truthy — so the guard has to test the SEQ, not the collection
    // (partial-operations-and-optional-types.md §3.2). Written the old way
    // they now spin forever, which is why `to_truthy` folds a collection
    // condition to a constant AND warns about it: this is the exact shape a
    // missed phase-4 site takes, and it is what the warning is for.

    #[test]
    fn test_map_truthy_terminates() {
        assert_result("(def walk (fn [c] (if (empty? c) 0 (walk (rest c))))) (walk {1 10 2 20})", "0");
    }

    #[test]
    fn test_vector_truthy_terminates() {
        assert_result("(def walk (fn [c] (if (empty? c) 0 (walk (rest c))))) (walk [1 2 3])", "0");
    }

    #[test]
    fn test_set_truthy_terminates() {
        assert_result("(def walk (fn [c] (if (empty? c) 0 (walk (rest c))))) (walk #{1 2})", "0");
    }

    #[test]
    fn test_a_collection_condition_is_statically_true() {
        // The other half: a bare collection in condition position has no
        // falsy value since phase 2, so the else branch is unreachable and
        // `to_truthy` folds the condition to constant true — WITH a warning,
        // because this is the exact shape a missed nil-punning migration
        // takes and the author almost certainly meant `(seq …)`.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(if [1 2] \"t\" \"f\")").unwrap(), "t");
        let warns = lisp.take_warnings();
        assert!(warns.iter().any(|w| w.contains("always truthy") && w.contains("Vector")),
            "the fold must WARN — a silent fold hides the migration hazard: {warns:?}");
        assert_eq!(lisp.eval("(if [] \"t\" \"f\")").unwrap(), "t", "an EMPTY vector too");
        assert_eq!(lisp.eval("(if {} \"t\" \"f\")").unwrap(), "t");
        assert_eq!(lisp.eval("(if '() \"t\" \"f\")").unwrap(), "t", "…and the empty list");
        // `seq` is how you ask the question the old idiom meant to ask —
        // and the honest spellings warn about nothing.
        lisp.take_warnings();
        assert_eq!(lisp.eval("(if (empty? []) \"f\" \"t\")").unwrap(), "f");
        assert_eq!(lisp.eval("(if (empty? '()) \"f\" \"t\")").unwrap(), "f");
        assert_eq!(lisp.eval("(if (empty? [1]) \"f\" \"t\")").unwrap(), "t");
        assert_eq!(lisp.take_warnings(), Vec::<String>::new(),
            "asking the emptiness question properly is not warn-worthy");
    }

    // =====================================================================
    // Map iteration with prelude functions
    // =====================================================================

    #[test]
    fn test_map_iteration_nth_values() {
        // Extract values from map entries via nth
        let s = new_lisp().eval("(map (fn [kv] (nth kv 1)) {1 10 2 20 3 30})").unwrap();
        // Order is non-deterministic, check we got 3 values
        assert!(s.starts_with("(") && s.ends_with(")"), "expected list, got: {}", s);
        assert!(s.contains("10") && s.contains("20") && s.contains("30"), "missing vals: {}", s);
    }

    #[test]
    fn test_map_iteration_nth_keys() {
        let s = new_lisp().eval("(map (fn [kv] (nth kv 0)) {1 10 2 20})").unwrap();
        assert!(s.contains("1") && s.contains("2"), "missing keys: {}", s);
    }

    #[test]
    fn test_filter_on_vector() {
        assert_eq!(new_lisp().eval("(filter (fn [x] (> x 2)) [1 2 3 4 5])").unwrap(), "(3 4 5)");
    }

    #[test]
    fn test_reduce_on_vector() {
        assert_eq!(new_lisp().eval("(reduce (fn [a b] (+ a b)) 0 [1 2 3 4 5])").unwrap(), "15");
    }

    #[test]
    fn test_map_on_vector() {
        assert_eq!(new_lisp().eval("(map (fn [x] (* x 2)) [1 2 3])").unwrap(), "(2 4 6)");
    }

    // =====================================================================
    // Map/Set specific operations
    // =====================================================================

    #[test]
    fn test_keys_vals() {
        let s = new_bare().eval("(keys {1 10 2 20})").unwrap();
        assert!(s.contains("1") && s.contains("2"), "keys missing: {}", s);
    }

    #[test]
    fn test_vals() {
        let s = new_bare().eval("(vals {1 10 2 20})").unwrap();
        assert!(s.contains("10") && s.contains("20"), "vals missing: {}", s);
    }

    #[test]
    fn test_dissoc() {
        let s = new_bare().eval("(dissoc {1 10 2 20} 1)").unwrap();
        assert!(s.contains("2 20") && !s.contains("1 10"), "dissoc wrong: {}", s);
    }

    #[test]
    fn test_disj() {
        let s = new_bare().eval("(disj #{1 2 3} 2)").unwrap();
        assert!(s.contains("1") && s.contains("3") && !s.contains("2"), "disj wrong: {}", s);
    }

    #[test]
    fn test_merge() {
        let s = new_bare().eval("(merge {1 10} {2 20})").unwrap();
        assert!(s.contains("1 10") && s.contains("2 20"), "merge wrong: {}", s);
    }

    #[test]
    fn test_union() {
        let s = new_bare().eval("(union #{1 2} #{2 3})").unwrap();
        assert!(s.contains("1") && s.contains("2") && s.contains("3"), "union wrong: {}", s);
    }

    #[test]
    fn test_intersection() {
        let s = new_bare().eval("(intersection #{1 2 3} #{2 3 4})").unwrap();
        assert!(s.contains("2") && s.contains("3"), "intersection wrong: {}", s);
    }

    #[test]
    fn test_difference() {
        assert_result("(difference #{1 2 3} #{2 3})", "#{1}");
    }

    // =====================================================================
    // `Int^boxed` — PrimOp dests whose runtime helper returns a LispVal ptr
    // while the compiler knows the payload's type (Stage 3, TODO §17).
    // `runtime_poly_count` returns `*mut LispValLayout`, so `Count`'s dest is
    // `(Int, Boxed)`. These pin the two boundaries that reconcile that rep;
    // both were silently wrong when `Count` was typed `Any`, and both are
    // invisible to a bare `(count …)` assertion.
    // =====================================================================

    // ========================================================================
    // Typed collections (M4) — behavior. The IR-level production is pinned in
    // type_inference.rs; these assert the same things still RUN, since an
    // element type that codegen cannot honor is worse than no element type.
    // ========================================================================

    #[test]
    fn test_typed_element_flows_into_arithmetic() {
        // `first` of a `List<Int>` is `Int^boxed`; consuming it as a number is
        // where the checked unbox has to land.
        assert_result("(+ 1 (first (list 1 2 3)))", "2");
        assert_result("(* (first [2 3]) (first (rest [2 3])))", "6");
        assert_result("(+ 0.5 (first [1.5 2.5]))", "2.0");
    }

    #[test]
    fn test_typed_elements_survive_mixed_and_nested_collections() {
        // A union element stays runnable — nothing may assume a single tag.
        assert_result(r#"(first (list 1 "s"))"#, "1");
        assert_result(r#"(first (rest (list 1 "s")))"#, "s");
        // Matrices: the shape typed collections must keep (Vector<Vector<Float>>).
        assert_result("(first (first [[1.5 2.5] [3.5 4.5]]))", "1.5");
        assert_result("(count (first [[1 2 3] [4]]))", "3");
        // Past the depth cap the element erases, but the value is unchanged.
        assert_result("(first (first (first [[[7]]])))", "7");
    }

    #[test]
    fn test_element_read_of_empty_collection_traps_at_the_read() {
        // WAS `…_is_nil_not_a_wrong_int`, and its own comment named the
        // problem: "typing it `Int` is a claim the runtime can refuse". The
        // refusal used to land on the CONSUMER — `(+ 1 (first …))` failed with
        // "type assertion failed", blaming the addition for the empty list.
        // Phase 3b moves the error to the read, where the bug is.
        assert!(new_bare().eval("(first (list))").unwrap_err().to_string()
            .contains("first: empty collection"));

        let err = new_bare().eval("(+ 1 (first (rest (list 1))))")
            .unwrap_err().to_string();
        assert!(err.contains("first: empty collection"),
            "the FIRST error recorded wins, and it names the read: {err}");

        // The escape hatch keeps the old reading available, at the call site.
        assert_result("(first (list) nil)", "nil");
        assert_result("(first (rest (list 1)) nil)", "nil");
    }

    #[test]
    fn test_collection_ops_preserve_elements_end_to_end() {
        assert_result("(count (cons 0 (list 1 2)))", "3");
        assert_result("(first (conj [1 2] 3))", "1");
        assert_result(r#"(count (concat (list 1) (list "s") (list true)))"#, "3");
        assert_result("(first (rest (concat (list 1) (list 2))))", "2");
        assert_result(r#"(count (assoc {"a" 1} "b" 2))"#, "2");
    }

    #[test]
    fn test_recursive_builder_runs_with_its_inferred_element() {
        // The fixpoint's payoff has to survive codegen: a `cons`-shaped
        // recursion typed `List<Int>` must still produce the right values.
        let mut lisp = new_bare();
        lisp.eval("(def build (fn [i n] (if (>= i n) '() (cons i (build (+ i 1) n)))))")
            .unwrap();
        assert_eq!(lisp.eval("(build 0 4)").unwrap(), "(0 1 2 3)");
        assert_eq!(lisp.eval("(count (build 0 10))").unwrap(), "10");
        assert_eq!(lisp.eval("(+ 1 (first (build 3 9)))").unwrap(), "4");
    }

    /// The exit criterion of typed collections, as an assertion instead of a
    /// hand-read IR dump: mapping a NAMED function over a typed collection must
    /// reach an unboxed `(Int) -> Int` clone. If the element type stops flowing,
    /// `inc` gets a boxed-param clone from the runtime path instead and this
    /// goes red while every behavioral test stays green.
    #[test]
    fn test_map_over_typed_list_reaches_an_unboxed_callee_clone() {
        let mut lisp = new_lisp();
        lisp.eval("(def inc (fn [x] (+ x 1)))").unwrap();
        assert_eq!(lisp.eval("(map inc (list 1 2 3))").unwrap(), "(2 3 4)");

        let Backend::Jit { cs, .. } = &lisp.backend else {
            panic!("JIT backend expected");
        };

        let unboxed_int_clones = cs.functions.values()
            .filter(|f| cs.clone_origins.contains_key(&f.id))
            .filter(|f| f.params.iter().any(|p|
                *p.ty() == Type::Int && p.rep() == Rep::Native))
            .count();

        assert!(unboxed_int_clones > 0,
            "no (Int, Native) clone was created — the element type did not reach the callee");

        // And the collection param itself carried its element, which is what
        // made the arg concrete enough to specialize on.
        let typed_coll_clones = cs.functions.values()
            .filter(|f| f.params.iter().any(|p| *p.ty() == Type::list(Type::Int)))
            .count();

        assert!(typed_coll_clones > 0, "no clone was specialized on List<Int>");
    }

    /// `(range n)` is a lazy source whose elements are Ints to the type
    /// system, and `(doall (range n))` is the typed list it used to be.
    #[test]
    fn test_prelude_range_is_a_lazy_source_with_int_elements() {
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(count (range 5))").unwrap(), "5");
        assert_eq!(lisp.eval("(type (range 5))").unwrap(), ":Range");
        assert_eq!(lisp.eval("(get (inferred-type (first (range 5))) :type)").unwrap(), "Int");
        assert_eq!(lisp.eval("(get (inferred-type (doall (range 5))) :type)").unwrap(), "List<Int>");
        assert_eq!(lisp.eval("(doall (range 5 0 -2))").unwrap(), "(5 3 1)");
        assert_eq!(lisp.eval("(doall (range 0))").unwrap(), "()");
    }

    /// Consuming position: `coerce((Int, Boxed) → (Int, Native))` must insert
    /// the checked unbox, or `get_int_operand` panics on a PointerValue.
    #[test]
    fn test_count_in_arithmetic_unboxes() {
        assert_result("(+ 1 (count [1 2 3]))", "4");
        assert_result("(* (count [1 2]) (count #{7 8 9}))", "6");
    }

    /// Return position: the clone's return type joins to `Int` (canonical rep
    /// Native, so an i64 signature) while the terminator hands back the ptr
    /// from `runtime_poly_count` — "Function return type does not match
    /// operand type of return inst". Reconciled in `apply_types`.
    #[test]
    fn test_count_as_sole_fn_body_returns_boxed_int() {
        assert_result("(def len (fn [coll] (count coll))) (len (list 1 2 3))", "3");
        assert_result("(def len (fn [coll] (count coll))) (+ 1 (len [1 2]))", "3");
    }

    // =====================================================================
    // Empty collection edge cases
    // =====================================================================

    #[test]
    fn test_count_empty_map() {
        assert_result("(count {})", "0");
    }

    #[test]
    fn test_count_empty_set() {
        assert_result("(count #{})", "0");
    }

    #[test]
    fn test_first_empty_vector() {
        // An ACCESS on an empty collection traps (§3.1); the defaulted arity
        // is how you ask for nil instead.
        assert!(new_bare().eval("(first [])").is_err());
        assert_result("(first [] nil)", "nil");
    }

    #[test]
    fn test_rest_empty_vector() {
        // Container-preserving AND total (§6): an empty vector, not nil.
        assert_result("(rest [])", "[]");
        assert_result("(empty? (rest []))", "true");
    }

    #[test]
    fn test_seq_map() {
        assert_result("(count (seq {1 10 2 20}))", "2");
    }

    #[test]
    fn test_seq_set() {
        assert_result("(count (seq #{1 2 3}))", "3");
    }

    #[test]
    fn test_empty_map_is_truthy() {
        // Empty map {} is truthy (it's a map, not nil) but empty? returns true
        assert_result("(empty? {})", "true");
    }

    #[test]
    fn test_conj_nil() {
        // (conj nil x) → (x)
        assert_result("(conj '() 1)", "(1)");
    }

    #[test]
    fn test_get_missing_returns_nil() {
        assert_result("(get {1 10} 99)", "nil");
    }

    #[test]
    fn test_nth_out_of_bounds() {
        assert!(new_bare().eval("(nth [1 2 3] 99)").is_err());
        assert_result("(nth [1 2 3] 99 nil)", "nil");
    }

    // ── Polymorphic ops: comprehensive coverage across collection types ──

    #[test]
    fn test_poly_first_map() {
        // first on map returns a [key value] vector — count is 2
        assert_result("(count (first {1 2}))", "2");
    }

    #[test]
    fn test_poly_first_set() {
        assert_result("(first #{42})", "42");
    }

    #[test]
    fn test_poly_rest_list() {
        assert_result("(rest (list 1 2 3))", "(2 3)");
    }

    #[test]
    fn test_poly_rest_map() {
        // `rest` is TOTAL since phase 2 — it answers the receiver's own
        // EMPTY value, never nil. `{}` is truthy; `(seq {})` is how you ask.
        assert_result("(rest {1 2})", "{}");
        assert_result("(empty? (rest {1 2}))", "true");
    }

    #[test]
    fn test_poly_rest_set() {
        assert_result("(rest #{42})", "#{}");
        assert_result("(empty? (rest #{42}))", "true");
    }

    #[test]
    fn test_poly_conj_map() {
        // conj on map takes a [key value] vector pair
        assert_result("(count (conj {1 2} [3 4]))", "2");
    }

    #[test]
    fn test_poly_empty_string() {
        assert_result(r#"(empty? "")"#, "true");
    }

    #[test]
    fn test_poly_empty_nonempty_string() {
        assert_result(r#"(empty? "abc")"#, "false");
    }

    #[test]
    fn test_poly_empty_list() {
        assert_result("(empty? (list 1))", "false");
    }

    #[test]
    fn test_poly_empty_empty_list() {
        assert_result("(empty? '())", "true");
    }

    #[test]
    fn test_poly_empty_set() {
        assert_result("(empty? #{})", "true");
    }

    #[test]
    fn test_poly_seq_list() {
        assert_result("(seq (list 1 2 3))", "(1 2 3)");
    }

    #[test]
    fn test_count_string_hello() {
        assert_result(r#"(count "hello")"#, "5");
    }

    #[test]
    fn test_count_empty_string() {
        assert_result(r#"(count "")"#, "0");
    }

    // ============================================================================
    // Type Annotations (`name@Type`) — end-to-end: source → result.
    //
    // We can't assert the *inferred types* from here, only observable behavior:
    // (1) annotated forms produce correct values (via the elide / Unbox / Box
    //     lowering in TypeApplicator::lower_type_asserts), and
    // (2) inconsistent annotations and call-args are rejected at *compile time*
    //     (the TypeAssert `meet` in inference + the get_or_create_clone `meet`),
    //     never reaching codegen.
    //
    // NOTE: only the `name@Type` binding form is wired (fn params, let bindings).
    // Inline expression asserts `(@ expr Type)` are not parser-supported yet.
    // ============================================================================

    #[test]
    fn a_malformed_or_stray_at_sign_is_a_compile_error() {
        for source in ["(@ 5)", "(@)", "(@ 5 Int 6)"] {
            let err = new_bare().eval(source).unwrap_err().to_string();
            assert!(err.contains("a type annotation takes a form and a type"), "{source}: {err}");
        }
        for source in ["(+ 1 @ Int)", "(let [x 5] x@ Int)", "@"] {
            let err = new_bare().eval(source).unwrap_err().to_string();
            assert!(err.contains("a stray `@`"), "{source}: {err}");
        }
        assert!(new_bare().eval("(@ 5 1)").is_err());
        assert_result("(@ 5 Int)", "5");
    }

    #[test]
    fn test_annot_param_single() {
        // Annotated param on an inline lambda, called on the same form.
        assert_result("((fn [x@Int] (+ x 1)) 41)", "42");
    }

    #[test]
    fn test_annot_param_multi() {
        assert_result("((fn [a@Int b@Int] (+ a b)) 3 4)", "7");
    }

    #[test]
    fn test_annot_def_then_call_persists() {
        // Annotated named function defined, then called on later evals (the
        // asm.js-style param-annotation workflow: no call site needed to type it).
        let mut lisp = new_bare();
        lisp.eval("(def inc (fn [x@Int] (+ x 1)))").unwrap();
        assert_eq!(lisp.eval("(inc 5)").unwrap(), "6");
        assert_eq!(lisp.eval("(inc 100)").unwrap(), "101");
    }

    #[test]
    fn test_annot_let_scalar_elide() {
        // value already Int, assert Int → representation-preserving elide path.
        assert_result("(let [x@Int 5] (+ x 1))", "6");
    }

    #[test]
    fn test_annot_let_string_elide() {
        // value already String (pointer), assert String → elide (both pointers).
        assert_result(r#"(let [s@String "hi"] s)"#, "hi");
    }

    #[test]
    fn test_annot_let_binding_on_call_result() {
        // Annotated binding whose init is a function-call result (boxed at the
        // call boundary). Exercises the annotation lowering on a non-literal init.
        let mut lisp = new_bare();
        lisp.eval("(def pick (fn [a b] (if (< a 0) a b)))").unwrap();
        assert_eq!(lisp.eval("(let [x@Int (pick 3 7)] (+ x 100))").unwrap(), "107");
    }

    #[test]
    fn test_annot_contradiction_let_binding() {
        // String value bound to an @Int slot → caught at compile time by the
        // TypeAssert `meet` in inference (does NOT reach codegen). Fresh instance:
        // a compile error poisons the REPL compilation_state.
        let err = new_bare().eval(r#"(let [x@Int "42"] x)"#).unwrap_err().to_string();
        assert!(err.contains("Type assertion conflict"), "unexpected error: {err}");
    }

    #[test]
    fn test_annot_contradiction_call_arg_inline() {
        // Annotated param called with a String literal → get_or_create_clone `meet`
        // (declared Int vs call-site String = Bottom) rejects it at compile time.
        let err = new_bare().eval(r#"((fn [x@Int] x) "hello")"#).unwrap_err().to_string();
        assert!(err.contains("cannot be called with"), "unexpected error: {err}");
    }

    #[test]
    fn test_annot_contradiction_call_arg_named() {
        // Same contradiction, but through a named function across evals.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x@Int] x))").unwrap();
        let err = lisp.eval(r#"(f "hello")"#).unwrap_err().to_string();
        assert!(err.contains("cannot be called with"), "unexpected error: {err}");
    }

    #[test]
    fn test_annot_union_result_narrows_with_checked_unbox() {
        // The init is a call whose static type is a boxed union (if returns Int
        // OR String). Since the type-vs-rep split, @Int on an (Int | String)
        // value NARROWS (meet's union-member intersection) and lowers to a
        // checked unbox — it is no longer a compile-time contradiction. The
        // Int branch runs; the String branch traps gracefully at runtime.
        let mut lisp = new_bare();
        lisp.eval(r#"(def gimme (fn [b] (if b 7 "nope")))"#).unwrap();
        assert_eq!(lisp.eval("(let [x@Int (gimme (= 1 1))] (+ x 1))").unwrap(), "8");
        let err = lisp.eval("(let [x@Int (gimme (= 1 2))] (+ x 1))").unwrap_err().to_string();
        assert!(err.contains("type assertion failed"), "unexpected error: {err}");
    }

    #[test]
    fn test_annot_boxed_unknown_narrows_with_checked_unbox() {
        // TODO #11's general case: @Int on a boxed unknown (a list element)
        // is (Int, Boxed) — a representable state with an obvious coercion —
        // not a lattice contradiction. Wrong runtime tag traps gracefully.
        assert_result("(let [x@Int (car (list 5))] (+ x 1))", "6");
        let err = new_bare().eval(r#"(let [x@Int (car (list "s"))] (+ x 1))"#)
            .unwrap_err().to_string();
        assert!(err.contains("Type assertion conflict"), "unexpected error: {err}");
    }

    // ========================================================================
    // Annotation ELEMENT types (M4 Phase 2). `read_type` returns parametric
    // types, so an annotation is a type source for element knowledge the same
    // way inference is — including where inference is structurally blind.
    // ========================================================================

    #[test]
    fn test_annot_element_types_parse_in_every_surface_form() {
        assert_result("(def f (fn [xs@[Int]] (count xs))) (f [1 2 3])", "3");
        assert_result("(def g (fn [xs@(list Int)] (first xs))) (+ 1 (g (list 5 6)))", "6");
        assert_result("(def g2 (fn [xs@'(Int)] (count xs))) (g2 (list 5 6))", "2");
        assert_result(r#"(def p (fn [m@{String Int}] (count m))) (p {"a" 1})"#, "1");
        assert_result("(def q (fn [s@#{Int}] (count s))) (q #{1 2})", "2");
        assert_result("(def t (fn [f@(fn [Int] Int)] (f 2))) (t (fn [x] (* x 3)))", "6");
        // Nested, at the depth cap.
        assert_result("(def r (fn [m@[[Int]]] (count (first m)))) (r [[1 2 3]])", "3");
        // let-bindings, not just params.
        assert_result("(let [v@[Int] [1 2 3]] (first v))", "1");
        assert_result("(let [v@[Int] [1 2]] (+ 1 (first v)))", "2");
    }

    #[test]
    fn test_annot_nilable_accepts_both_value_and_nil() {
        // (? Int) reads as (Int | Nil). An Int satisfies it via the Int member;
        // a nil literal (typed List(Bottom)) satisfies it because a list of
        // uninhabited elements can only BE nil — the empty-list-is-nil arm.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x@(? Int)] (if x 1 0)))").unwrap();
        assert_eq!(lisp.eval("(f 5)").unwrap(), "1");
        assert_eq!(lisp.eval("(f nil)").unwrap(), "0");
    }

    #[test]
    fn test_runtime_dispatch_keys_nil_args_as_nil() {
        // A nil flowing through a HOF reaches runtime specialization as
        // TAG_NIL, which now maps to Type::Nil (not Any): the clone's param is
        // Nil, whose truthiness is statically false.
        let mut lisp = new_lisp();
        lisp.eval("(def zero-if-nil (fn [x] (if x 1 0)))").unwrap();
        assert_eq!(lisp.eval("(map zero-if-nil (list nil nil))").unwrap(), "(0 0)");
    }

    #[test]
    fn test_cons_onto_a_runtime_dispatched_nil() {
        // Boyer regression: a clone runtime-specialized with a TAG_NIL arg has
        // a Nil-typed param, and consing onto it is the empty-list base case —
        // the ListCons/Head/Tail codegen gates must accept Nil (the value is a
        // valid boxed TAG_NIL the runtime helpers already guard for). Before
        // the fix this bailed "expects argument of type List! Got: Nil" and
        // the failed specialization aborted the process.
        let mut lisp = new_lisp();
        lisp.eval("(def onto (fn [l] (cons 1 l)))").unwrap();
        assert_eq!(lisp.eval("(map onto (list nil (list 2)))").unwrap(), "((1) (1 2))");
    }

    // ====================================================================
    // Occurrence narrowing (SP1 commit 1): `(if s …)` on a bare local symbol
    // emits branch-head Narrow defs; uses inside each branch see the narrowed
    // type. Structural assertions live in ir_builder_tests; these pin the
    // end-to-end behavior on both compile paths.
    // ====================================================================

    #[test]
    fn test_narrowing_union_local_discharges_nil_in_truthy_branch() {
        // s : Union[Int, nil] (an if-join). The truthy branch's (+ s 1) sees
        // Int; the falsy branch never touches s. Both runtime paths return.
        let mut lisp = new_bare();
        lisp.eval("(def pick (fn [b] (let [s (if b 5 nil)] (if s (+ s 1) 0))))").unwrap();
        assert_eq!(lisp.eval("(pick true)").unwrap(), "6");
        assert_eq!(lisp.eval("(pick false)").unwrap(), "0");
    }

    #[test]
    fn test_narrowing_nilable_annotated_param_uses_value_in_branch() {
        // Like test_annot_nilable_accepts_both_value_and_nil, but the truthy
        // branch USES the scrutinee arithmetically — the (? Int) union must
        // discharge to Int inside the branch.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x@(? Int)] (if x (+ x 1) 0)))").unwrap();
        assert_eq!(lisp.eval("(f 5)").unwrap(), "6");
        assert_eq!(lisp.eval("(f nil)").unwrap(), "0");
    }

    #[test]
    fn test_narrowing_lambda_through_hof_runtime_path() {
        // Narrow instructions reach codegen through runtime specialization
        // (map → specialize_for_types): its pipeline must lower them like
        // apply_all does. Also exercises a TAG_NIL-keyed clone whose truthy
        // branch does arithmetic on a Nil-typed operand (dead branch).
        let mut lisp = new_lisp();
        lisp.eval("(def bump (fn [x] (if x (+ x 1) 0)))").unwrap();
        assert_eq!(lisp.eval("(map bump (list 1 2 3))").unwrap(), "(2 3 4)");
        assert_eq!(lisp.eval("(map bump (list nil 5))").unwrap(), "(0 6)");
    }

    #[test]
    fn test_annotated_lambda_through_hof_stays_correct() {
        // Companion to specialize_for_types gaining lower_type_asserts: an
        // annotated lambda param is a TypeAssert in the IR. NOTE this cannot
        // pin the fix behaviorally — without it the failed specialization is
        // caught by SP1c0's containment and the caller falls back gracefully,
        // so only performance differs. The hard pin for the runtime-path
        // lowering is test_narrowing_lambda_through_hof_runtime_path, which
        // DOES fail (verified) when the pass is removed from the pipeline.
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(map (fn [x@Int] (+ x 1)) (list 1 2 3))").unwrap(), "(2 3 4)");
    }

    /// The point of Phase 2: an annotation is a type source where inference has
    /// nothing to go on. Structural assertion, because the VALUES are identical
    /// either way — this is the only thing that can see the annotation working.
    #[test]
    fn test_annot_element_type_reaches_a_specialized_clone() {
        let mut lisp = new_bare();
        lisp.eval("(def sum-ints (fn [xs@[Int]] (if (empty? xs) 0 (+ (first xs) (sum-ints (rest xs))))))")
            .unwrap();
        assert_eq!(lisp.eval("(sum-ints [1 2 3])").unwrap(), "6");

        let Backend::Jit { cs, .. } = &lisp.backend else {
            panic!("JIT backend expected");
        };

        assert!(cs.functions.values().any(|f|
                f.params.iter().any(|p| *p.ty() == Type::vector(Type::Int))),
            "annotation should specialize the clone on Vector<Int>, got {:?}",
            cs.functions.values()
                .map(|f| f.params.iter().map(|p| p.ty().to_string()).collect::<Vec<_>>())
                .collect::<Vec<_>>());
    }

    /// A conflicting element annotation must be diagnosed, not left to codegen.
    /// `Vector<Int> ⊓ Vector<String>` is `Vector<Bottom>`, NOT `Bottom`, so the
    /// top-level emptiness test these paths used to do never fired and the error
    /// surfaced as `Unexpected value Bottom^boxed in get_int_operand` (or, worse,
    /// not at all).
    #[test]
    fn test_annot_element_conflict_is_diagnosed() {
        // let-binding, element never consumed as Int — used to return "a".
        let err = new_bare().eval(r#"(let [v@[Int] ["a" "b"]] (first v))"#)
            .unwrap_err().to_string();
        assert!(err.contains("Type assertion conflict"), "unexpected error: {err}");

        // …and when it IS consumed as Int — used to leak get_int_operand.
        let err = new_bare().eval(r#"(let [v@[Int] ["a"]] (+ 1 (first v)))"#)
            .unwrap_err().to_string();
        assert!(err.contains("Type assertion conflict"), "unexpected error: {err}");

        // Annotated parameter vs a conflicting argument, both directions.
        let err = new_bare().eval(r#"(def h (fn [xs@[Int]] (first xs))) (h ["a"])"#)
            .unwrap_err().to_string();
        assert!(err.contains("declares parameter"), "unexpected error: {err}");

        // …including when the body never touches an element — used to return 2.
        let err = new_bare().eval(r#"(def m (fn [xs@[String]] (count xs))) (m [1 2])"#)
            .unwrap_err().to_string();
        assert!(err.contains("declares parameter"), "unexpected error: {err}");
    }

    /// The cases that LOOK like conflicts and must not be rejected — this is
    /// what makes the check element-concreteness-based rather than a plain
    /// `meet == Bottom`.
    #[test]
    fn test_annot_element_narrowing_still_permitted() {
        // An EMPTY collection satisfies any element annotation. Its element type
        // is Bottom, which is not concrete, so it is exempt by construction —
        // no non-emptiness analysis needed.
        assert_result("(let [v@[Int] []] (count v))", "0");
        assert_result("(let [v@'(Int) '()] (count v))", "0");
        // …and the container itself must still match: `'()` is a List, so a
        // Vector annotation on it is a genuine conflict, not a narrowing.
        let err = new_bare().eval("(let [v@[Int] '()] (count v))")
            .unwrap_err().to_string();
        assert!(err.contains("Type assertion conflict"), "unexpected error: {err}");
        // Narrowing an unrefined value is the entire purpose of an annotation.
        assert_result("(def w (fn [xs] (let [ys@[Int] xs] (count ys)))) (w [1 2])", "2");
    }

    // ============================================================================
    // Tag-typed runtime specialization — indirect calls where function identity
    // is lost (phi-selected) dispatch through runtime_specialize with real arg
    // tags, producing AllBoxed clones: (T, Boxed) params, boxed return.
    // ============================================================================

    #[test]
    fn test_indirect_dispatch_tag_typed_int() {
        // Unannotated defs: the Int param type comes from the runtime tag alone.
        let mut lisp = new_bare();
        lisp.eval("(def inc (fn [x] (+ x 1)))").unwrap();
        lisp.eval("(def dec (fn [x] (- x 1)))").unwrap();
        assert_eq!(lisp.eval("((if true inc dec) 5)").unwrap(), "6");
        assert_eq!(lisp.eval("((if false inc dec) 5)").unwrap(), "4");
    }

    #[test]
    fn test_indirect_dispatch_tag_typed_float() {
        // A (Float, Boxed) param must select the float flavor end-to-end.
        let mut lisp = new_bare();
        lisp.eval("(def finc (fn [x] (+ x 1.0)))").unwrap();
        assert_eq!(lisp.eval("((if true finc finc) 1.5)").unwrap(), "2.5");
    }

    #[test]
    fn test_indirect_dispatch_nested_callee_clone_emitted() {
        // Specializing wrap also creates a clone of inc (its body callee) —
        // every clone the analysis creates must reach LLVM, and wrap's return
        // must be re-boxed after the body call is rewritten to a native
        // DirectCall.
        let mut lisp = new_bare();
        lisp.eval("(def inc (fn [x] (+ x 1)))").unwrap();
        lisp.eval("(def wrap (fn [x] (inc x)))").unwrap();
        assert_eq!(lisp.eval("((if true wrap wrap) 5)").unwrap(), "6");
    }

    #[test]
    fn test_indirect_dispatch_identity_boxed_scalar_return() {
        // The clone returns its own (Int, Boxed) param — boxed value, scalar
        // type — and the signature must still return ptr.
        let mut lisp = new_bare();
        lisp.eval("(def id (fn [x] x))").unwrap();
        assert_eq!(lisp.eval("((if true id id) 7)").unwrap(), "7");
    }

    // ============================================================================
    // Session recovery after compile errors (the old `compilation_state`
    // take/restore poisoning — now structurally impossible: `cs` lives in
    // `Backend::Jit`, never `mem::take`n. See proposals/compiler-state-ownership.md)
    // ============================================================================

    #[test]
    fn test_session_survives_compile_error() {
        // The original poisoning repro: any lower_to_ir error used to leave
        // compilation_state = None, and EVERY later form failed with
        // "codegen with empty namespace!" until restart.
        let mut lisp = new_bare();
        assert!(lisp.eval(r#"(let [x@Int "42"] x)"#).is_err());
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
        // State carried across the error is intact, not just fresh evals:
        lisp.eval("(def n 40)").unwrap();
        assert!(lisp.eval(r#"(let [y@Int "nope"] y)"#).is_err());
        assert_eq!(lisp.eval("(+ n 2)").unwrap(), "42");
    }

    #[test]
    fn test_session_survives_repeated_and_corrected_error() {
        // Same *corrected* form re-evaluates after failing (exercises recovery
        // when the failed attempt already touched cs/LLVM declarations), and a
        // repeated identical error stays graceful rather than compounding.
        let mut lisp = new_bare();
        assert!(lisp.eval(r#"(let [x@Int "42"] x)"#).is_err());
        assert!(lisp.eval(r#"(let [x@Int "42"] x)"#).is_err());
        assert_eq!(lisp.eval("(let [x@Int 42] x)").unwrap(), "42");
    }

    #[test]
    fn test_interpreter_backend_smoke() {
        // Backend::Interpreted through the same enum-dispatched eval path.
        let mut lisp = Tantalisp::new_without_prelude(DEBUG_MODE, true, false).expect("Failed Tantalisp::new_without_prelude");
        lisp.eval("(def inc (fn [x] (+ x 1)))").unwrap();
        assert_eq!(lisp.eval("(inc 41)").unwrap(), "42");
    }

    #[test]
    fn test_annot_contradiction_global_string() {
        // A global holding a String, bound to an @Int slot → the LoadGlobal type
        // (String) meets Int to Bottom at compile time.
        let mut lisp = new_bare();
        lisp.eval(r#"(def g "hello")"#).unwrap();
        let err = lisp.eval("(let [x@Int g] (+ x 1))").unwrap_err().to_string();
        assert!(err.contains("Type assertion conflict"), "unexpected error: {err}");
    }

    // ---- prefix `(@ expr Type)` surface ----
    // The tests above all spell annotations with the `name@Type` sugar. These
    // compile the explicit form the sugar desugars to, end-to-end. Reader-level
    // equivalence is pinned in `parser.rs`; these assert the whole pipeline
    // (reader → ir_builder → inference → codegen) treats the two the same.

    #[test]
    fn test_annot_prefix_param_binding() {
        // (fn [(@ x Int)] ...) — annotated param, prefix spelling.
        assert_result("((fn [(@ x Int)] (+ x 1)) 41)", "42");
    }

    #[test]
    fn test_annot_prefix_param_multi() {
        assert_result("((fn [(@ a Int) (@ b Int)] (+ a b)) 3 4)", "7");
    }

    #[test]
    fn test_annot_prefix_param_mixed_with_sugar() {
        // Both surfaces in one param vector — they lower to the same shape, so
        // mixing them is meaningless to everything downstream of the reader.
        assert_result("((fn [(@ a Int) b@Int] (+ a b)) 3 4)", "7");
    }

    #[test]
    fn test_annot_prefix_let_binding() {
        assert_result("(let [(@ x Int) 5] (+ x 1))", "6");
    }

    #[test]
    fn test_annot_prefix_let_string() {
        assert_result(r#"(let [(@ s String) "hi"] s)"#, "hi");
    }

    #[test]
    fn test_annot_prefix_def_then_call_persists() {
        // Prefix twin of test_annot_def_then_call_persists: an annotated param
        // types the function with no call site, across evals.
        let mut lisp = new_bare();
        lisp.eval("(def inc (fn [(@ x Int)] (+ x 1)))").unwrap();
        assert_eq!(lisp.eval("(inc 5)").unwrap(), "6");
        assert_eq!(lisp.eval("(inc 100)").unwrap(), "101");
    }

    #[test]
    fn test_annot_prefix_inline_on_literal() {
        // `(@ 5 Int)` in expression position — unreachable via the sugar, which
        // only annotates symbols. Lowers through lower_list's `@`-head arm.
        assert_result("(@ 5 Int)", "5");
        assert_result("(+ (@ 5 Int) 1)", "6");
    }

    #[test]
    fn test_annot_prefix_inline_on_call_result() {
        // Annotation on a computed, boxed value — the case the sugar can't spell.
        let mut lisp = new_bare();
        lisp.eval("(def pick (fn [a b] (if (< a 0) a b)))").unwrap();
        assert_eq!(lisp.eval("(+ (@ (pick 3 7) Int) 100)").unwrap(), "107");
    }

    #[test]
    fn test_annot_prefix_contradiction_let_binding() {
        // Contradictions are caught identically whichever surface spells them
        // (compare test_annot_contradiction_let_binding). Fresh instance: a
        // compile error poisons the REPL compilation_state.
        let err = new_bare().eval(r#"(let [(@ x Int) "42"] x)"#).unwrap_err().to_string();
        assert!(err.contains("Type assertion conflict"), "unexpected error: {err}");
    }

    #[test]
    fn test_annot_prefix_contradiction_inline_literal() {
        // (@ "42" Int) — the inline form's own contradiction path.
        let err = new_bare().eval(r#"(@ "42" Int)"#).unwrap_err().to_string();
        assert!(err.contains("Type assertion conflict"), "unexpected error: {err}");
    }

    #[test]
    fn test_annot_prefix_contradiction_call_arg() {
        let err = new_bare().eval(r#"((fn [(@ x Int)] x) "hello")"#).unwrap_err().to_string();
        assert!(err.contains("cannot be called with"), "unexpected error: {err}");
    }

    // ===== (nano-time) primitive — benchmark-harness timing source =====

    #[test]
    fn test_nano_time_monotonic_jit() {
        let mut lisp = new_bare();
        let t0: i64 = lisp.eval("(nano-time)").unwrap().parse().unwrap();
        let t1: i64 = lisp.eval("(nano-time)").unwrap().parse().unwrap();
        assert!(t0 >= 0, "nano-time returned negative: {t0}");
        assert!(t1 >= t0, "nano-time went backwards: {t0} -> {t1}");
    }

    #[test]
    fn test_nano_time_delta_in_one_program_jit() {
        // The driver's core pattern: two readings and their difference,
        // compiled inside a single form (native i64s, no boxing round-trip).
        let mut lisp = new_bare();
        let d: i64 = lisp.eval("(let [t0 (nano-time) t1 (nano-time)] (- t1 t0))")
            .unwrap().parse().unwrap();
        assert!(d >= 0, "elapsed time negative: {d}");
    }

    #[test]
    fn test_nano_time_rejects_args() {
        assert!(new_bare().eval("(nano-time 1)").is_err());
    }

    #[test]
    fn test_nano_time_monotonic_interpreter() {
        // Backend parity (see bug #12 / parity TODO): same source, interpreted.
        let mut lisp = Tantalisp::new_without_prelude(DEBUG_MODE, true, false).expect("Failed Tantalisp::new_without_prelude");
        let t0: i64 = lisp.eval("(nano-time)").unwrap().parse().unwrap();
        let t1: i64 = lisp.eval("(nano-time)").unwrap().parse().unwrap();
        assert!(t1 >= t0, "nano-time went backwards: {t0} -> {t1}");
    }

    #[test]
    fn test_println_formats_lists_symbols_keywords() {
        // Found by the benchmark harness (takl driver): runtime_println's
        // lisp_val_to_display_string had no TAG_LIST/TAG_SYMBOL/TAG_KEYWORD arms
        // and printed "<unknown tag=3>". The REPL echo path was unaffected —
        // this guards the runtime formatter specifically. println prints to
        // stdout (not captured here); the regression signal is the *echoed
        // return of the value itself* sharing the same formatter path in REPL
        // display, plus println not erroring on a list argument.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(list 1 2 3)").unwrap(), "(1 2 3)");
        assert_eq!(lisp.eval("(println (list 1 2 3))").unwrap(), "nil");
        assert_eq!(lisp.eval("(println (quote (a b :c)))").unwrap(), "nil");
    }

    #[test]
    fn test_println_boxes_native_values_by_representation() {
        // Found by the benchmark harness (sumf driver, 2026-07-29): the Println
        // arm boxed every non-pointer operand with box_int, so a Native Float
        // hit into_int_value() and panicked, and a Native Bool would have been
        // boxed as an Int. Boxing here must be representation-driven
        // (box_value), not value-shape-driven. The float literal case
        // reproduces on its own — `(println 1.5)` — and predates the typed
        // collections work; what changed is that a Float-returning call now
        // arrives Native instead of Boxed, which is how the driver hit it.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(println 1.5)").unwrap(), "nil");
        assert_eq!(lisp.eval("(println (< 1 2))").unwrap(), "nil");
        assert_eq!(lisp.eval("(println (+ 0.5 1))").unwrap(), "nil");
        // The driver's shape: println of a call whose return type is Float.
        lisp.eval("(def fmain (fn [] (+ 0.0 1)))").unwrap();
        assert_eq!(lisp.eval("(println (fmain))").unwrap(), "nil");
    }

    // ===== type predicates (symbol?, number?, ... — tag checks → Bool) =====

    #[test]
    fn test_type_predicates_boxed_path() {
        // Values reaching the predicate boxed (list elements) take the
        // runtime tag-load + compare path.
        assert_result("(symbol? (car '(a)))", "true");
        assert_result("(symbol? (car '(1)))", "false");
        assert_result("(number? (car '(1)))", "true");
        assert_result("(keyword? (car '(:k)))", "true");
        assert_result("(string? (car (list \"s\")))", "true");
        assert_result("(list? '(1 2))", "true");
        // Phase 2 separated them: `'()` is a LIST and is not nil.
        assert_result("(list? '())", "true");
        assert_result("(nil? '())", "false");
        assert_result("(nil? nil)", "true");
        assert_result("(list? nil)", "false");
        assert_result("(fn? (fn [x] x))", "true");
    }

    #[test]
    fn test_type_predicates_native_fast_path() {
        // Natively-repped values (unboxed i64/f64/i1) constant-fold.
        assert_result("(number? (+ 1 2))", "true");
        assert_result("(int? (+ 1 2))", "true");
        assert_result("(float? (+ 1 2))", "false");
        assert_result("(symbol? (+ 1 2))", "false");
        assert_result("(bool? (< 1 2))", "true");
        assert_result("(number? (+ 0.5 1.0))", "true");
    }

    #[test]
    fn test_type_predicates_collections() {
        assert_result("(map? {:a 1})", "true");
        assert_result("(vector? [1])", "true");
        assert_result("(set? #{1})", "true");
        assert_result("(map? [1])", "false");
    }

    #[test]
    fn test_type_predicates_interpreter_parity() {
        let mut lisp = Tantalisp::new_without_prelude(DEBUG_MODE, true, false).expect("Failed Tantalisp::new_without_prelude");
        assert_eq!(lisp.eval("(symbol? (quote a))").unwrap(), "true");
        assert_eq!(lisp.eval("(number? 3)").unwrap(), "true");
        assert_eq!(lisp.eval("(list? (list 1))").unwrap(), "true");
        // Phase 2 parity: the empty list is a LIST, not nil — the old
        // expectation here (`(nil? (list))` → true) pinned the interpreter
        // DISAGREEING with the JIT, which has answered false since `f714426`.
        assert_eq!(lisp.eval("(nil? (list))").unwrap(), "false");
        assert_eq!(lisp.eval("(list? (list))").unwrap(), "true");
        assert_eq!(lisp.eval("(nil? nil)").unwrap(), "true");
    }

    #[test]
    fn test_lambda_literal_in_if_then_branch() {
        // Bug #15: emit_lambda ran re_arrange_blocks on the restored OUTER
        // builder instead of the lambda's own — RPO from entry drops blocks
        // not yet jump-targeted, and mid-if the merge block is exactly that.
        // Then-branch crashed with "IRBuilder current_block not found!";
        // else-branch accidentally worked (then's jump had made merge
        // reachable by the time else lowered).
        assert_result("((if true (fn [t] (+ t 1)) 99) 5)", "6");
        assert_result("(if true ((fn [t] (+ t 1)) 5) 99)", "6");
        assert_result("(if false 99 ((fn [t] (+ t 1)) 5))", "6");
        // dead then-branch lambda must also compile
        assert_result("(if false (fn [t] t) 99)", "99");
    }

    // NOTE on the runtime tag-trap (lisp_val_check_tag → type_assert_error_handler):
    // it is a *backstop* for a value that is statically `Type::Any` yet non-Int at
    // runtime. Because `meet` rejects every statically-known mismatch above at
    // compile time (String/BoxedLispVal/Union vs Int all = Bottom), and inference
    // rarely leaves a genuinely-`Any` value that turns out non-Int, the trap is not
    // reachable from ordinary source here — so there's no e2e test for its message.
    // The happy path (correct unboxes never trapping) is covered by the entire
    // arithmetic/list/HOF suite, which unboxes constantly.

    // ============================================================================
    // Records (deftype) — Phase R1
    // ============================================================================

    #[test]
    fn test_deftype_define_construct_display() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(Point 1 2)").unwrap(), "#Point{:x 1 :y 2}",
            "display must name the type and fields through the def table");
    }

    #[test]
    fn test_deftype_cross_line_persistence() {
        // Type AND constructor survive across REPL lines (separate eval calls).
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def p (Point 1 2))").unwrap();
        assert_eq!(lisp.eval("p").unwrap(), "#Point{:x 1 :y 2}");
    }

    #[test]
    fn test_record_equality_is_nominal_then_structural() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(deftype Pair [x@Int y@Int])").unwrap();
        lisp.eval("(def p (Point 1 2))").unwrap();
        assert_eq!(lisp.eval("(= p (Point 1 2))").unwrap(), "true");
        assert_eq!(lisp.eval("(= p (Point 1 3))").unwrap(), "false");
        assert_eq!(lisp.eval("(= p (Pair 1 2))").unwrap(), "false",
            "identical fields must not cross nominal types");
        assert_eq!(lisp.eval("(!= p (Pair 1 2))").unwrap(), "true");
    }

    #[test]
    fn test_record_constructor_reached_through_indirect_call() {
        // The §7.5 both-compile-paths gate: a HOF param resolves to the
        // constructor at RUNTIME, so runtime_specialize compiles a clone whose
        // body is MakeRecord — the map-inc bug class for new instructions.
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def mk (fn [f] (f 7 8)))").unwrap();
        assert_eq!(lisp.eval("(mk Point)").unwrap(), "#Point{:x 7 :y 8}");
    }

    #[test]
    fn test_record_unannotated_fields_hold_anything() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Box2 [a b])").unwrap();
        assert_eq!(lisp.eval("(Box2 \"s\" (list 1 2))").unwrap(), "#Box2{:a s :b (1 2)}");
    }

    #[test]
    fn test_recursive_deftype_constructs_nested_values() {
        // (deftype Tree [value@Int kids@(list Tree)]) — the field type names
        // the type being defined; instances nest structurally.
        let mut lisp = new_bare();
        lisp.eval("(deftype Tree [value@Int kids@(list Tree)])").unwrap();
        lisp.eval("(def leaf (Tree 1 (list)))").unwrap();
        assert_eq!(lisp.eval("(Tree 2 (list leaf))").unwrap(),
            // `(list)` is `()` since phase 2 — the empty list is a value now,
            // and it is the SAME value as `'()`.
            "#Tree{:value 2 :kids (#Tree{:value 1 :kids ()})}");
    }

    #[test]
    fn test_records_nest_in_collections_and_equality_recurses() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(= (list (Point 1 2)) (list (Point 1 2)))").unwrap(), "true");
        assert_eq!(lisp.eval("(count (list (Point 1 2) (Point 3 4)))").unwrap(), "2");
    }

    // ============================================================================
    // Sums (defsum) — Phase S
    // ============================================================================

    #[test]
    fn test_defsum_define_construct_display() {
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        assert_eq!(lisp.eval("(Circle 3)").unwrap(), "#Circle{:r 3}",
            "variants construct and display like any record");
        assert_eq!(lisp.eval("(Rect. 2 4)").unwrap(), "#Rect{:w 2 :h 4}",
            "the dot-constructor surface works for variants too");
    }

    #[test]
    fn test_defsum_cross_line_field_access_and_equality() {
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(def c (Circle 5))").unwrap();
        assert_eq!(lisp.eval("(.r c)").unwrap(), "5");
        assert_eq!(lisp.eval("(= c (Circle 5))").unwrap(), "true");
        assert_eq!(lisp.eval("(= c (Circle 6))").unwrap(), "false");
        assert_eq!(lisp.eval("(= (Circle 2) (Rect 2 2))").unwrap(), "false",
            "variants are nominally distinct");
    }

    #[test]
    fn test_sibling_variants_phi_to_the_sum() {
        // §11.1's whole point: the phi after (if c (Circle 1) (Rect 2 3))
        // joins to SumT(Shape) — a codegen-legal boxed type — instead of
        // collapsing to an anonymous union. Both branches must run.
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(def pick (fn [c] (if c (Circle 1) (Rect 2 3))))").unwrap();
        assert_eq!(lisp.eval("(pick true)").unwrap(), "#Circle{:r 1}");
        assert_eq!(lisp.eval("(pick false)").unwrap(), "#Rect{:w 2 :h 3}");
    }

    #[test]
    fn test_defsum_fieldless_variants() {
        let mut lisp = new_bare();
        lisp.eval("(defsum Color (Red) (Green) (Blue))").unwrap();
        assert_eq!(lisp.eval("(= (Red) (Red))").unwrap(), "true");
        assert_eq!(lisp.eval("(= (Red) (Green))").unwrap(), "false");
    }

    #[test]
    fn test_defsum_variant_constructor_through_indirect_call() {
        // The §7.5 both-compile-paths gate for defsum's constructors.
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(def mk (fn [f] (f 7)))").unwrap();
        assert_eq!(lisp.eval("(mk Circle)").unwrap(), "#Circle{:r 7}");
    }

    #[test]
    fn test_nary_arithmetic() {
        // Valid Clojure, previously died in emit_prim_op ("Add required
        // exactly 2 arguments") — n-ary arithmetic now folds left at
        // lowering, one table consult per pair.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(+ 1 2 3)").unwrap(), "6");
        assert_eq!(lisp.eval("(+ 1 2 3 4 5)").unwrap(), "15");
        assert_eq!(lisp.eval("(- 10 1 2)").unwrap(), "7", "subtraction folds LEFT");
        assert_eq!(lisp.eval("(* 2 3 4)").unwrap(), "24");
        assert_eq!(lisp.eval("(/ 100 5 2)").unwrap(), "10", "division folds LEFT");
        assert_eq!(lisp.eval("(+ 1 2.5 0.5)").unwrap(), "4.0",
            "per-pair typing: Int+Float promotes at each step");
        // Inside a function body and through specialization.
        lisp.eval("(def f (fn [a b c] (+ a b c)))").unwrap();
        assert_eq!(lisp.eval("(f 1 2 3)").unwrap(), "6");
    }

    #[test]
    fn test_nary_arithmetic_dispatches_per_pair_on_records() {
        // The fold happens BEFORE each table consult, so a record type with
        // a binary Arith impl chains n-ary like Ints do.
        let mut lisp = new_bare();
        lisp.eval("(deftype C [v@Int])").unwrap();
        lisp.eval("(extend-type C Arith (+ [a b] (C (+ (.v a) (.v b)))))").unwrap();
        assert_eq!(lisp.eval("(+ (C 1) (C 2) (C 3))").unwrap(), "#C{:v 6}");
    }

    // ============================================================================
    // match — Phase S
    // ============================================================================

    #[test]
    fn test_match_exhaustive_over_sum_typed_param() {
        // The headline: a SumT-annotated param, all variants covered, no _,
        // field binds fully typed — and the result feeds arithmetic.
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(def area (fn [s@Shape] (match s (Circle [r] (* r r)) (Rect [w h] (* w h)))))").unwrap();
        assert_eq!(lisp.eval("(area (Circle 5))").unwrap(), "25");
        assert_eq!(lisp.eval("(area (Rect 3 4))").unwrap(), "12");
        assert_eq!(lisp.eval("(+ 1 (area (Circle 2)))").unwrap(), "5",
            "the match's value participates in arithmetic");
    }

    #[test]
    fn test_match_exhaustiveness_is_enforced_on_sum_scrutinees() {
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        let err = lisp.eval("(def f (fn [s@Shape] (match s (Circle [r] r))))")
            .unwrap_err().to_string();
        assert!(err.contains("not exhaustive") && err.contains("Rect"),
            "must list the missing variant, got: {err}");
        // A catch-all discharges the obligation.
        lisp.eval("(def g (fn [s@Shape] (match s (Circle [r] r) (_ 0))))").unwrap();
        assert_eq!(lisp.eval("(g (Rect 3 4))").unwrap(), "0");
        assert_eq!(lisp.eval("(g (Circle 9))").unwrap(), "9");
    }

    #[test]
    fn test_match_on_untyped_scrutinee_falls_back_at_runtime() {
        // An Any scrutinee compiles without exhaustiveness; a runtime value
        // matching no arm reaches the graceful no-match error.
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def f (fn [s] (match s (Circle [r] r))))").unwrap();
        assert_eq!(lisp.eval("(f (Circle 6))").unwrap(), "6");
        let err = lisp.eval("(f (Point 1 2))").unwrap_err().to_string();
        assert!(err.contains("no matching variant") && err.contains("Point"),
            "the miss must name what arrived, got: {err}");
        let err = lisp.eval("(f 42)").unwrap_err().to_string();
        assert!(err.contains("no matching variant"), "non-records miss too: {err}");
    }

    #[test]
    fn test_match_static_mistakes_are_compile_errors() {
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(defsum Color (Red) (Green))").unwrap();
        // A variant of a DIFFERENT sum can never match.
        let err = lisp.eval("(def f (fn [s@Shape] (match s (Circle [r] r) (Red [] 0))))")
            .unwrap_err().to_string();
        assert!(err.contains("not a member of sum"), "got: {err}");
        // A statically non-record scrutinee with variant arms is a mistake.
        let err = lisp.eval("(def g (fn [x@Int] (match x (Circle [r] r))))")
            .unwrap_err().to_string();
        assert!(err.contains("no variant pattern can match"), "got: {err}");
        // Bind arity must match the variant's field count.
        let err = lisp.eval("(def h (fn [s@Shape] (match s (Circle [a b] a) (Rect [w h] w))))")
            .unwrap_err().to_string();
        assert!(err.contains("1 field(s), pattern binds 2"), "got: {err}");
    }

    #[test]
    fn test_match_through_hofs_and_lambda_captures() {
        // Both-compile-paths gate for the new instructions, plus the capture
        // analysis: a lambda in an arm body closes over the arm's field bind.
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(def area (fn [s] (match s (Circle [r] (* r r)) (Rect [w h] (* w h)))))").unwrap();
        assert_eq!(lisp.eval("(area (Circle 3))").unwrap(), "9");
        lisp.eval("(def scaled (fn [s k] (match s (Circle [r] ((fn [] (* r k)))) (_ 0))))").unwrap();
        assert_eq!(lisp.eval("(scaled (Circle 4) 10)").unwrap(), "40",
            "arm binds and outer params must both be capturable");
    }

    #[test]
    fn test_immediately_invoked_lambda_in_branch_phis_correctly() {
        // Pre-existing bug found by match's test shapes (repros with plain
        // `if` at 575a8e0): an IIFE result in one branch phi'd against a
        // native int produced invalid IR — apply_types' Call special-case
        // re-diverged ssa_info's rep from the instruction dest AFTER
        // normalize_phi_inputs had already run, eliding the needed unbox.
        // Fixed by syncing type+rep and normalizing after all dest fixups.
        let mut lisp = new_bare();
        lisp.eval("(def g (fn [s k] (if s ((fn [] (* 2 k))) 0)))").unwrap();
        assert_eq!(lisp.eval("(g true 10)").unwrap(), "20");
        assert_eq!(lisp.eval("(g false 10)").unwrap(), "0");
    }

    #[test]
    fn test_sum_dispatch_ordering_record_sumt_any() {
        // §11.3/§8.2: most-specific-wins orders Record(v) < SumT(s) < Any —
        // an extend-type on the SUM covers every variant, a variant-specific
        // impl beats it, and the sum-wide impl beats extend-type Any. All of
        // it falls out of Record{sum: Some(s)} <: SumT(s); the method table
        // needed no changes.
        let mut lisp = new_bare();
        lisp.eval("(defprotocol Describe (describe [x]))").unwrap();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(extend-type Shape Describe (describe [s] \"a shape\"))").unwrap();
        assert_eq!(lisp.eval("(describe (Circle 1))").unwrap(), "a shape");
        assert_eq!(lisp.eval("(describe (Rect 1 2))").unwrap(), "a shape");

        lisp.eval("(extend-type Circle Describe (describe [c] \"a circle\"))").unwrap();
        assert_eq!(lisp.eval("(describe (Circle 1))").unwrap(), "a circle",
            "variant-specific impl must beat the sum-wide one");
        assert_eq!(lisp.eval("(describe (Rect 1 2))").unwrap(), "a shape",
            "the sibling still resolves to the sum-wide impl");

        lisp.eval("(extend-type Any Describe (describe [x] \"something\"))").unwrap();
        assert_eq!(lisp.eval("(describe (Rect 1 2))").unwrap(), "a shape",
            "SumT beats Any");
        assert_eq!(lisp.eval("(describe 5)").unwrap(), "something");
    }

    #[test]
    fn test_sum_dispatch_through_dynamic_receiver() {
        // The runtime-dispatch half: an Any receiver resolves through the
        // runtime key, which since c1 derives sum membership from the def
        // table — so a SumT row matches a variant value at RUNTIME too.
        let mut lisp = new_bare();
        lisp.eval("(defprotocol Describe (describe [x]))").unwrap();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(extend-type Shape Describe (describe [s] \"a shape\"))").unwrap();
        lisp.eval("(def poke (fn [x] (describe x)))").unwrap();
        assert_eq!(lisp.eval("(poke (Circle 1))").unwrap(), "a shape");
        assert_eq!(lisp.eval("(poke (Rect 1 2))").unwrap(), "a shape");
    }

    #[test]
    fn test_satisfies_sees_sum_wide_registrations() {
        let mut lisp = new_bare();
        lisp.eval("(defprotocol Describe (describe [x]))").unwrap();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(extend-type Shape Describe (describe [s] \"a shape\"))").unwrap();
        assert_eq!(lisp.eval("(satisfies? Describe (Circle 1))").unwrap(), "true",
            "a variant satisfies through its sum's registration (subtyping)");
        assert_eq!(lisp.eval("(satisfies? Describe (Point 1 2))").unwrap(), "false");
    }

    #[test]
    fn test_def_match_shadows_the_special_form() {
        // `match` collides with a classic Lisp identifier — Gabriel's browse
        // defines its own unification matcher named `match` (this broke the
        // browse benchmark the day the special form landed). The (def + …)
        // rule applies: a user definition claims the name, for calls AND
        // value position, including self-recursion inside the defining fn.
        let mut lisp = new_bare();
        lisp.eval("(def match (fn [p d] (if p (match false (+ d 1)) d)))").unwrap();
        assert_eq!(lisp.eval("(match true 5)").unwrap(), "6");
        lisp.eval("(def apply-it (fn [f a b] (f a b)))").unwrap();
        assert_eq!(lisp.eval("(apply-it match true 5)").unwrap(), "6",
            "a shadowed match works as a VALUE too");
        // And in a session that never defines it, the special form is live.
        let mut lisp2 = new_bare();
        lisp2.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        assert_eq!(lisp2.eval("(match (Circle 3) (Circle [r] r) (_ 0))").unwrap(), "3");
    }

    #[test]
    fn test_match_arms_can_return_variants() {
        // Arms returning sibling variants phi to the sum, and the result
        // matches again downstream — SumT round-trips through match.
        let mut lisp = new_bare();
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        lisp.eval("(def flip (fn [s@Shape] (match s (Circle [r] (Rect r r)) (Rect [w h] (Circle w)))))").unwrap();
        assert_eq!(lisp.eval("(flip (Circle 5))").unwrap(), "#Rect{:w 5 :h 5}");
        lisp.eval("(def twice (fn [s@Shape] (flip (flip s))))").unwrap();
        assert_eq!(lisp.eval("(twice (Circle 5))").unwrap(), "#Circle{:r 5}");
    }

    #[test]
    fn test_deftype_redefinition_mints_a_new_identity() {
        // Redefinition allocates a fresh TypeId; old instances keep the old id
        // and are =-distinct from new ones (§4.1's honest-nominal-cost rule).
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def old (Point 1 2))").unwrap();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(= old (Point 1 2))").unwrap(), "false",
            "old instances must not equal new-identity instances");
        assert_eq!(lisp.eval("old").unwrap(), "#Point{:x 1 :y 2}", "old instances still print");
    }

    #[test]
    fn test_record_is_truthy() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(if (Point 1 2) :yes :no)").unwrap(), ":yes");
    }

    // --- (.x p) field access -------------------------------------------------

    #[test]
    fn test_field_access_on_static_record() {
        // Receiver statically Record -> typed RecordGet, and the Int^boxed
        // result participates in arithmetic (checked unbox).
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(.x (Point 1 2))").unwrap(), "1");
        assert_eq!(lisp.eval("(.y (Point 1 2))").unwrap(), "2");
        assert_eq!(lisp.eval("(+ (.x (Point 40 0)) 2)").unwrap(), "42");
    }

    #[test]
    fn test_field_access_on_annotated_binding() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(let [q@Point (Point 5 6)] (.y q))").unwrap(), "6");
        assert_eq!(lisp.eval("((fn [p@Point] (.x p)) (Point 7 8))").unwrap(), "7");
    }

    #[test]
    fn test_field_access_on_any_receiver_goes_dynamic() {
        // Unannotated fn param is Any at lowering -> RecordGetDyn through the
        // compiler handle; still returns the right value.
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def getx (fn [p] (.x p)))").unwrap();
        assert_eq!(lisp.eval("(getx (Point 41 0))").unwrap(), "41");
    }

    #[test]
    fn test_field_access_error_paths() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(deftype Pair [a@Int])").unwrap();

        // Statically-known mistakes are COMPILE errors...
        let err = lisp.eval("(.z (Point 1 2))").unwrap_err().to_string();
        assert!(err.contains("no field :z on Point"), "got: {err}");
        let err = lisp.eval("(.x 5)").unwrap_err().to_string();
        assert!(err.contains("non-record type Int"), "got: {err}");

        // ...dynamic mistakes are graceful RUNTIME errors, not crashes.
        lisp.eval("(def getx (fn [p] (.x p)))").unwrap();
        let err = lisp.eval("(getx 5)").unwrap_err().to_string();
        assert!(err.contains("non-record value"), "got: {err}");
        let err = lisp.eval("(getx (Pair 1))").unwrap_err().to_string();
        assert!(err.contains("no field :x on Pair"), "got: {err}");

        // And the session survives all of it (no compilation-state poisoning).
        assert_eq!(lisp.eval("(.x (Point 1 2))").unwrap(), "1");
    }

    #[test]
    fn test_field_access_nested_records() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(deftype Line [a@Point b@Point])").unwrap();
        // (.a l) is typed Record(Point), so the chained access stays typed.
        assert_eq!(lisp.eval("(.x (.a (Line (Point 1 2) (Point 3 4))))").unwrap(), "1");
        assert_eq!(lisp.eval("(.y (.b (Line (Point 1 2) (Point 3 4))))").unwrap(), "4");
    }

    #[test]
    fn test_records_through_prelude_hofs() {
        // Records flow through map/filter/sum — the runtime-specialization
        // path with record args and field access inside the lambda.
        let mut lisp = new_lisp();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def pts (list (Point 1 2) (Point 3 4) (Point 5 6)))").unwrap();
        assert_eq!(lisp.eval("(map (fn [p] (.x p)) pts)").unwrap(), "(1 3 5)");
        assert_eq!(lisp.eval("(sum (map (fn [p] (.y p)) pts))").unwrap(), "12");
        assert_eq!(lisp.eval("(count (filter (fn [p] (> (.x p) 2)) pts))").unwrap(), "2");
    }

    #[test]
    fn test_deftype_in_another_namespace() {
        let mut lisp = new_bare();
        lisp.eval("(in-ns geo)").unwrap();
        lisp.eval("(deftype P [v@Int])").unwrap();
        assert_eq!(lisp.eval("(.v (P 9))").unwrap(), "9");
    }

    #[test]
    fn test_constructor_arity_mismatch_errors_without_crashing() {
        // Same behavior as any fn called with the wrong arity today
        // (an LLVM verification error — a pre-existing general gap, records
        // are not special). The bar here: an ERROR, not an abort, and the
        // session survives.
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert!(lisp.eval("(Point 1)").is_err());
        assert_eq!(lisp.eval("(.x (Point 1 2))").unwrap(), "1", "session must survive");
    }

    #[test]
    fn test_record_as_def_value_and_reload() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def origin (Point 0 0))").unwrap();
        // Read it back across lines, in expressions and in constructors.
        assert_eq!(lisp.eval("(.x origin)").unwrap(), "0");
        lisp.eval("(deftype Line [a@Point b@Point])").unwrap();
        assert_eq!(lisp.eval("(.y (.b (Line origin (Point 2 3))))").unwrap(), "3");
    }

    // --- checked construction (Phase R2) -------------------------------------
    // No TypeAssert machinery needed: the constructor's DECLARED signature is
    // enforced at every call boundary by the existing pipeline — direct calls
    // at compile time, indirect/dynamic calls by tag-typed specialization.
    // These tests pin that guarantee (user-defined-types §7.1).

    #[test]
    fn test_checked_construction_rejects_wrong_scalar_types() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();

        // Direct call, statically wrong.
        let err = lisp.eval("(Point \"a\" 2)").unwrap_err().to_string();
        assert!(err.contains("parameter 0 as Int"), "got: {err}");

        // Indirect call: the constructor reaches the arg check at runtime.
        lisp.eval("(def mk (fn [f] (f \"a\" 2)))").unwrap();
        let err = lisp.eval("(mk Point)").unwrap_err().to_string();
        assert!(err.contains("cannot be called with String"), "got: {err}");

        // Session survives; correct construction still works.
        assert_eq!(lisp.eval("(Point 1 2)").unwrap(), "#Point{:x 1 :y 2}");
    }

    #[test]
    fn test_checked_construction_on_dynamic_values() {
        // A value that is Any at compile time is checked by RUNTIME tag.
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def good (first (list 5)))").unwrap();
        assert_eq!(lisp.eval("(Point good 2)").unwrap(), "#Point{:x 5 :y 2}");
        lisp.eval("(def bad (first (list \"abc\")))").unwrap();
        assert!(lisp.eval("(Point bad 2)").unwrap_err().to_string().contains("String"));
    }

    #[test]
    fn test_checked_construction_of_record_typed_fields() {
        // Nominal field types are enforced too, on both paths.
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(deftype Line [a@Point b@Point])").unwrap();
        assert!(lisp.eval("(Line 5 6)").is_err());
        lisp.eval("(def mk (fn [f a b] (f a b)))").unwrap();
        assert!(lisp.eval("(mk Line 5 6)").is_err());
        assert_eq!(lisp.eval("(.x (.a (Line (Point 1 2) (Point 3 4))))").unwrap(), "1");
    }

    #[test]
    fn test_unannotated_fields_are_not_checked() {
        // An Any field constrains nothing — correctly.
        let mut lisp = new_bare();
        lisp.eval("(deftype Box2 [a b])").unwrap();
        assert_eq!(lisp.eval("(Box2 \"s\" 1)").unwrap(), "#Box2{:a s :b 1}");
        lisp.eval("(def mk (fn [f] (f (list 1) false)))").unwrap();
        assert_eq!(lisp.eval("(mk Box2)").unwrap(), "#Box2{:a (1) :b false}");
    }

    // --- records under the polymorphic ops (Phase R2) ------------------------

    #[test]
    fn test_record_get_count_contains() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def p (Point 1 2))").unwrap();
        assert_eq!(lisp.eval("(get p :x)").unwrap(), "1", "field by keyword");
        assert_eq!(lisp.eval("(get p :nope)").unwrap(), "nil", "missing key is nil, like maps");
        assert_eq!(lisp.eval("(count p)").unwrap(), "2", "count = field count");
        assert_eq!(lisp.eval("(contains? p :y)").unwrap(), "true");
        assert_eq!(lisp.eval("(contains? p :z)").unwrap(), "false");
    }

    #[test]
    fn test_record_assoc_is_persistent_update() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(def p (Point 1 2))").unwrap();
        assert_eq!(lisp.eval("(assoc p :x 10)").unwrap(), "#Point{:x 10 :y 2}");
        assert_eq!(lisp.eval("p").unwrap(), "#Point{:x 1 :y 2}", "original untouched");
        // Result keeps its nominal identity.
        assert_eq!(lisp.eval("(= (assoc p :x 1) p)").unwrap(), "true");
    }

    #[test]
    fn test_record_assoc_unknown_field_errors_records_are_closed() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        let err = lisp.eval("(assoc (Point 1 2) :z 9)").unwrap_err().to_string();
        assert!(err.contains("records are closed"), "got: {err}");
        assert!(err.contains("Point"), "error must name the type; got: {err}");
        assert_eq!(lisp.eval("(count (Point 1 2))").unwrap(), "2", "session survives");
    }

    // --- SP1 c2: the core protocols (core.tlsp bootstrap) --------------------
    // first/rest/seq/count/nth/conj are protocol methods now (adopted from
    // the operator entries by core.tlsp, loaded in EVERY mode incl. bare).
    // The rest of the suite is the behavior-preservation oracle; these pin
    // what is genuinely NEW.

    #[test]
    fn test_core_method_as_a_value_through_hof() {
        // The defprotocol stub is the method's callable value form —
        // `(map first …)` did NOT work before c2 (no global for `first`).
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(map first (list (list 1 2) (list 3)))").unwrap(), "(1 3)");
        assert_eq!(lisp.eval("(map count (list [1 2] \"abc\" nil))").unwrap(), "(2 3 0)");
    }

    #[test]
    fn test_core_method_on_unsupported_type_is_a_graceful_no_method() {
        // Concrete non-collection receiver → NoMethod → runtime error, not a
        // crash and not a poisoned session.
        let mut lisp = new_bare();
        let err = lisp.eval("(first 42)").unwrap_err().to_string();
        assert!(err.contains("no method"), "got: {err}");
        assert!(err.contains("first"), "got: {err}");
        assert_eq!(lisp.eval("(first (list 7))").unwrap(), "7", "session survives");
    }

    #[test]
    fn test_user_seq_impl_dispatches_beside_builtin_rows() {
        // THE point of adoption: a user record implements the SAME `first`
        // the builtins use — statically, chained, and dynamically through a
        // HOF (dispatch on the record's type_id, the P4 cache).
        let mut lisp = new_lisp();
        lisp.eval("(deftype Cnt [n@Int])").unwrap();
        lisp.eval("(extend-type Cnt (Seq Int) (first [c] (.n c)) (rest [c] (Cnt (- (.n c) 1))))").unwrap();
        assert_eq!(lisp.eval("(first (Cnt 5))").unwrap(), "5");
        assert_eq!(lisp.eval("(first (rest (Cnt 5)))").unwrap(), "4");
        assert_eq!(lisp.eval("(first (list 9))").unwrap(), "9", "builtin rows intact beside the user row");
        assert_eq!(lisp.eval("(map first (list (Cnt 3) (Cnt 7)))").unwrap(), "(3 7)");
        assert_eq!(lisp.eval("(map first (list (list 1 2) (list 3)))").unwrap(), "(1 3)");
    }

    #[test]
    fn test_dynamic_intrinsic_dispatch_via_wrapper() {
        // An Any-typed receiver keeps the MethodCall through codegen; the
        // dynamic tier compiles the arity-N primop wrapper for the builtin
        // row (found as a segfault: the wrapper clone must carry the
        // env-first dispatch ABI). The depth-cap chain is the natural repro.
        assert_result("(first (first (first [[[7]]])))", "7");
        // Same shape, nil-punning flavor through the dynamic tier.
        let mut lisp = new_bare();
        lisp.eval("(def anyfy (fn [x] (first (list x))))").unwrap();
        assert_eq!(lisp.eval("(conj (anyfy nil) 7)").unwrap(), "(7)");
    }

    // --- SP1 c3: VecSeq — the userland index-stepping seq over a vector ----

    #[test]
    fn test_vecseq_steps_a_vector_with_o1_rest() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(first (VecSeq [7 8 9] 0))").unwrap(), "7");
        assert_eq!(lisp.eval("(first (rest (VecSeq [7 8 9] 0)))").unwrap(), "8");
        // Per-impl return type: rest keeps its NOMINAL identity while
        // elements remain (a VecSeq record — .idx proves it — displayed
        // through its Show impl as the remaining elements)…
        assert_eq!(lisp.eval("(rest (VecSeq [1 2] 0))").unwrap(), "(2)");
        assert_eq!(lisp.eval("(.idx (rest (VecSeq [1 2] 0)))").unwrap(), "1");
        // …and is TOTAL on exhaustion since phase 2: the cursor advances past
        // the end, which IS the empty seq. It shows as `()` and keeps its
        // container type — `(seq …)` is what reports the end now, which is
        // what terminates the prelude's `(if (seq s) …)` walks.
        assert_eq!(lisp.eval("(rest (VecSeq [1] 0))").unwrap(), "()");
        assert_eq!(lisp.eval("(type (rest (VecSeq [1] 0)))").unwrap(), ":VecSeq");
        assert_eq!(lisp.eval("(empty? (rest (VecSeq [1] 0)))").unwrap(), "true");
        // Exhaustion: `first` TRAPS (its impl is now just `nth`, whose bounds
        // check WAS the old nil arm), count 0.
        assert!(lisp.eval("(first (VecSeq [1] 1))").is_err());
        assert_eq!(lisp.eval("(count (VecSeq [1] 5))").unwrap(), "0");
    }

    #[test]
    fn test_vecseq_count_impl_overrides_the_record_default() {
        // deftype auto-implements Counted as field count (closed-map view);
        // VecSeq's explicit impl replaces that default with remaining
        // elements — and the impl body itself calls (count (.v s)), i.e. the
        // BUILTIN vector row, from inside the user row. Both dispatches in
        // one expression.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(count (VecSeq [1 2 3] 1))").unwrap(), "2");
        assert_eq!(lisp.eval("(count (VecSeq [1 2 3] 0))").unwrap(), "3");
    }

    #[test]
    fn test_vecseq_walks_through_recursion_and_hofs() {
        let mut lisp = new_lisp(); // map needs the prelude
        // Guarded with `(seq s)`, not `(first s)`: emptiness is a property of
        // the COLLECTION (§3.1), and testing the element only worked while
        // `first` answered nil on an empty seq. This is the phase-4 idiom.
        lisp.eval("(def vsum (fn [s] (if (empty? s) 0 (+ (first s) (vsum (rest s))))))").unwrap();
        assert_eq!(lisp.eval("(vsum (VecSeq [1 2 3] 0))").unwrap(), "6");
        // Dynamic dispatch by record type_id through a HOF, mixed with lists.
        assert_eq!(lisp.eval("(map first (list (VecSeq [7 8] 0) (list 9)))").unwrap(), "(7 9)");
    }

    // --- SP3: Reducible + the Top-type impl (extend-type Any) --------------
    // prelude reduce = (reduce-internal coll f acc). Registered impls
    // (Vector index loop, String char-at loop, per-element array loops)
    // iterate internally; everything else lands on the `extend-type Any`
    // seq-walk — Clojure's CollReduce-extends-Object, routed internally to
    // the entry's fallback slot (never a dispatch row).

    #[test]
    fn test_reduce_dispatches_per_receiver() {
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(reduce + 0 (list 1 2 3))").unwrap(), "6");
        assert_eq!(lisp.eval("(reduce + 0 [1 2 3])").unwrap(), "6");
        assert_eq!(lisp.eval("(reduce + 0.0 (array Float 1.5 2.5))").unwrap(), "4.0");
        assert_eq!(lisp.eval("(reduce + 0 (array Int 1 2 3))").unwrap(), "6");
        assert_eq!(lisp.eval(r#"(reduce (fn [acc c] (+ acc (char-int c))) 0 "ab")"#).unwrap(), "195");
        assert_eq!(lisp.eval("(reduce (fn [acc e] (+ acc (nth e 1))) 0 {:a 1 :b 2})").unwrap(), "3");
        assert_eq!(lisp.eval("(reduce + 0 nil)").unwrap(), "0");
        assert_eq!(lisp.eval("(sum [1 2 3 4])").unwrap(), "10");
    }

    #[test]
    fn test_top_type_impl_is_the_fallback_slot() {
        let mut lisp = new_lisp();
        // A record implementing only Seqable+Seq reduces through the
        // Top-type seq-walk — no Reducible impl of its own.
        lisp.eval("(deftype R3 [n@Int limit@Int])").unwrap();
        lisp.eval("(extend-type R3 (Seqable Int) (seq [r] r))").unwrap();
        lisp.eval("(extend-type R3 (Seq Int) (first [r] (.n r)) (rest [r] (R3. (+ (.n r) 3) (.limit r))) (empty? [r] (>= (.n r) (.limit r))))").unwrap();
        assert_eq!(lisp.eval("(reduce + 0 (R3. 0 10))").unwrap(), "18");
        assert_eq!(lisp.eval("(sum (R3. 0 10))").unwrap(), "18");

        // Structurally: (extend-type Any …) landed in the FALLBACK slot,
        // not as a dispatch row — no [Any] row exists to starve the
        // dynamic tier (the SP1 c2 lesson).
        let (_, entry) = lisp.namespaces.resolve_method("core", "reduce-internal")
            .expect("reduce-internal entry must exist");
        assert!(entry.fallback.is_some(), "the Any impl must occupy the fallback slot");
        assert!(!entry.impls.iter().any(|m| m.dispatch[0] == Type::Any),
            "no [Any] dispatch row may exist");

        // Methods WITHOUT a Top-type impl keep their NoMethod error.
        let e = lisp.eval("(first 42)").unwrap_err().to_string();
        assert!(e.contains("no method"), "got: {e}");
    }

    #[test]
    fn test_extend_type_any_is_userland_open() {
        // The catch-all is ordinary open extension — a user protocol can
        // register one at any time, and specific impls still beat it.
        let mut lisp = new_bare();
        lisp.eval("(defprotocol Describe (describe [x] String))").unwrap();
        lisp.eval(r#"(extend-type Any Describe (describe [x] (str "some " x)))"#).unwrap();
        lisp.eval("(deftype Pt [x@Int])").unwrap();
        lisp.eval(r#"(extend-type Pt Describe (describe [p] (str "point " (.x p))))"#).unwrap();
        assert_eq!(lisp.eval("(describe 42)").unwrap(), "some 42", "fallback for non-implementors");
        assert_eq!(lisp.eval("(describe (Pt. 3))").unwrap(), "point 3", "specific impl wins");
        assert_eq!(lisp.eval(r#"(describe "s")"#).unwrap(), "some s");
    }

    // --- Phase B: protocol bounds (§9.4) -----------------------------------
    // One relation underlies the phase: implements(T, protocol). `satisfies?`
    // is its user-facing reading — "does this value's type have a SPECIFIC
    // impl", which is deliberately NOT "would a call work" (a Top-type
    // fallback answers calls without making anything satisfy the protocol).

    #[test]
    fn test_satisfies_reads_the_implements_registry() {
        let mut lisp = new_bare();
        // Builtin seeds: the rows a protocol adopts ARE its membership facts.
        assert_eq!(lisp.eval("(satisfies? Seq (list 1 2))").unwrap(), "true");
        assert_eq!(lisp.eval("(satisfies? Seq [1 2])").unwrap(), "true");
        assert_eq!(lisp.eval(r#"(satisfies? Seq "ab")"#).unwrap(), "true");
        assert_eq!(lisp.eval("(satisfies? Seq 42)").unwrap(), "false");
        assert_eq!(lisp.eval("(satisfies? Seq (fn [x] x))").unwrap(), "false");
        // Nil-punning gives nil real dispatch rows, so the probe agrees with
        // what (first nil) actually does.
        assert_eq!(lisp.eval("(satisfies? Seq nil)").unwrap(), "true");
        // Explicit type arguments are accepted; membership is per protocol.
        assert_eq!(lisp.eval("(satisfies? (Seq Int) (list 1))").unwrap(), "true");
    }

    #[test]
    fn test_satisfies_counts_specific_impls_not_the_top_type_fallback() {
        let mut lisp = new_lisp();
        // Vector/String/Array have Reducible rows; a list reduces through the
        // (extend-type Any …) fallback — it works, but it does NOT satisfy.
        assert_eq!(lisp.eval("(reduce + 0 (list 1 2 3))").unwrap(), "6");
        assert_eq!(lisp.eval("(satisfies? Reducible (list 1 2 3))").unwrap(), "false");
        assert_eq!(lisp.eval("(satisfies? Reducible [1 2 3])").unwrap(), "true");
        assert_eq!(lisp.eval("(satisfies? Reducible (array Int 1 2))").unwrap(), "true");
        // …and the invariance of arrays is visible here too: only the four
        // registered element types are rows, each matched exactly.
        assert_eq!(lisp.eval("(satisfies? Reducible (array Float 1.5))").unwrap(), "true");
    }

    #[test]
    fn test_satisfies_sees_extend_type_registered_later() {
        // The probe must be a live registry read, not a constant folded from
        // the static type — an extend-type on a LATER line changes the answer
        // for a value the same session already probed.
        let mut lisp = new_bare();
        lisp.eval("(defprotocol Drawable (draw [x] String))").unwrap();
        lisp.eval("(deftype Sq [side@Int])").unwrap();
        assert_eq!(lisp.eval("(satisfies? Drawable (Sq. 2))").unwrap(), "false");
        lisp.eval(r#"(extend-type Sq Drawable (draw [s] (str "sq" (.side s))))"#).unwrap();
        assert_eq!(lisp.eval("(satisfies? Drawable (Sq. 2))").unwrap(), "true");
        assert_eq!(lisp.eval("(satisfies? Drawable 7)").unwrap(), "false");
        // Every record is Counted (deftype's auto-row) — a seeded fact, not
        // an extend-type one.
        assert_eq!(lisp.eval("(satisfies? Counted (Sq. 2))").unwrap(), "true");
        assert_eq!(lisp.eval("(satisfies? Show (Sq. 2))").unwrap(), "false");
    }

    #[test]
    fn test_satisfies_is_usable_as_a_condition() {
        let mut lisp = new_bare();
        assert_eq!(
            lisp.eval(r#"(if (satisfies? Seq [1]) "yes" "no")"#).unwrap(), "yes");
        assert_eq!(
            lisp.eval(r#"(def f (fn [x] (if (satisfies? Seq x) (first x) x)))"#).is_ok(), true);
        assert_eq!(lisp.eval("(f (list 5 6))").unwrap(), "5");
        assert_eq!(lisp.eval("(f 9)").unwrap(), "9");
    }

    #[test]
    fn test_satisfies_rejects_non_protocols_and_bad_arity() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Pt [x@Int])").unwrap();
        let e = lisp.eval("(satisfies? Pt (Pt. 1))").unwrap_err().to_string();
        assert!(e.contains("not a protocol"), "got: {e}");
        let e = lisp.eval("(satisfies? Nope 1)").unwrap_err().to_string();
        assert!(e.contains("unknown protocol"), "got: {e}");
        let e = lisp.eval("(satisfies? Seq)").unwrap_err().to_string();
        assert!(e.contains("satisfies?"), "got: {e}");
        // The session survives all three (the compile-error hygiene rule).
        assert_eq!(lisp.eval("(satisfies? Seq (list 1))").unwrap(), "true");
    }

    // Consumer 2: a protocol annotation is a BOUND. Checked at the call
    // boundary against statically-concrete arguments, where the error can
    // name the offending type — instead of surfacing as a method-miss deep
    // in the callee's body.

    #[test]
    fn test_protocol_bound_rejects_a_non_implementor_at_the_call() {
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [s@(Seq Int)] (first s)))").unwrap();
        assert_eq!(lisp.eval("(f (list 1 2 3))").unwrap(), "1");
        assert_eq!(lisp.eval(r#"(f "ab")"#).unwrap(), "\\a", "strings are seqs (SP2)");

        let e = lisp.eval("(f 42)").unwrap_err().to_string();
        assert!(e.contains("Int does not implement (Seq Int)"), "got: {e}");
        // The rejected call must leave no half-analyzed clone behind.
        assert_eq!(lisp.eval("(f (list 9))").unwrap(), "9");
    }

    #[test]
    fn test_protocol_bound_reads_the_registry_including_later_impls() {
        let mut lisp = new_bare();
        lisp.eval("(defprotocol (Sized T) (sz [x] Int))").unwrap();
        lisp.eval("(deftype B [n@Int])").unwrap();
        lisp.eval("(def g (fn [x@(Sized Int)] (sz x)))").unwrap();
        let e = lisp.eval("(g (B. 7))").unwrap_err().to_string();
        assert!(e.contains("does not implement (Sized Int)"), "got: {e}");

        lisp.eval("(extend-type B (Sized Int) (sz [b] (.n b)))").unwrap();
        assert_eq!(lisp.eval("(g (B. 7))").unwrap(), "7", "the bound is a live registry read");
        let e = lisp.eval("(g [1 2])").unwrap_err().to_string();
        assert!(e.contains("Vector<Int> does not implement"), "got: {e}");
    }

    #[test]
    fn test_protocol_bound_binds_container_elements() {
        let mut lisp = new_bare();
        lisp.eval("(def h (fn [xs@[(Seq Int)]] (count xs)))").unwrap();
        assert_eq!(lisp.eval("(h [(list 1) (list 2)])").unwrap(), "2");
        let e = lisp.eval("(h [1 2])").unwrap_err().to_string();
        assert!(e.contains("Int does not implement (Seq Int)"), "got: {e}");
    }

    #[test]
    fn test_protocol_bound_on_a_dynamic_arg_fails_gracefully() {
        // Through a HOF the argument is abstract at the static site, so the
        // bound is judged when the runtime keys arrive. It must stay a
        // graceful error — no crash, and the session keeps working.
        let mut lisp = new_lisp();
        lisp.eval("(def f (fn [s@(Seq Int)] (first s)))").unwrap();
        assert_eq!(lisp.eval("(map f (list (list 1 2) (list 3)))").unwrap(), "(1 3)");
        let e = lisp.eval("(map f (list 7 8))").unwrap_err().to_string();
        assert!(e.contains("does not implement") || e.contains("no method"), "got: {e}");
        assert_eq!(lisp.eval("(map f (list (list 4)))").unwrap(), "(4)");
    }

    #[test]
    fn test_protocol_bound_does_not_constrain_unannotated_params() {
        // The north star: annotations stay optional. Without one, the same
        // body keeps its dynamic behavior and only fails on a real miss.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [s] (first s)))").unwrap();
        assert_eq!(lisp.eval("(f (list 1 2))").unwrap(), "1");
        let e = lisp.eval("(f 42)").unwrap_err().to_string();
        assert!(e.contains("no method"), "an unannotated param must fail as a method-miss, got: {e}");
    }


    // Consumer 3: a protocol-typed receiver types a method call from the
    // DECLARED signature with the protocol's variables bound — the typeclass
    // payoff. Dispatch is untouched and stays dynamic.

    /// The bounded GENERIC clone of a one-param function: keyed on the
    /// protocol bound rather than a concrete type. `cs.functions` is a
    /// HashMap, so pin the shape wanted rather than taking the first match.
    fn bounded_clone_method_dests(lisp: &Tantalisp<'_>) -> Vec<String> {
        use crate::ir::instructions::Instruction;
        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
        let f = cs.functions.values()
            .find(|f| cs.clone_origins.contains_key(&f.id)
                && f.params.len() == 1
                && matches!(f.params[0].ty(), Type::Protocol(..)))
            .expect("a clone keyed on the protocol bound must exist");
        f.blocks.iter().flat_map(|bb| bb.instructions.iter())
            .filter_map(|i| match i {
                Instruction::MethodCall { dest, .. } => Some(dest.ty().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn test_protocol_bound_types_the_generic_body_from_the_declared_sig() {
        // (first s@(Seq Int)) is Int — the declared `T` with T bound by the
        // annotation's type argument — where before it was Any.
        //
        // Read `(Int | Nil)` until phase 3b: `Seq`'s declaration used to say
        // `(first [s] (? T))`. It says `T` now and traps on an empty seq
        // (partial-operations-and-optional-types.md §3.1), so what the bound
        // propagates got NARROWER. The claim under test — the body is typed
        // from the DECLARED signature with the protocol variable bound — is
        // unchanged, and is in fact shown better by a concrete answer.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [s@(Seq Int)] (first s)))").unwrap();
        assert_eq!(lisp.eval("(f (first (list (list 7 8) \"ab\")))").unwrap(), "7");
        let dests = bounded_clone_method_dests(&lisp);
        assert_eq!(dests, vec!["Int"],
            "(first s) must type as Int, the declared T with T bound");
        // …and the dispatch it describes still works, both ways.
        assert_eq!(lisp.eval("(f (list 1 2))").unwrap(), "1");
        assert_eq!(lisp.eval(r#"(f "ab")"#).unwrap(), "\\a");
    }

    #[test]
    fn test_only_the_declaring_protocols_variables_are_bound() {
        // `nth` is declared by Indexed, not Seq: a (Seq Int) receiver binds
        // nothing for it, so its return stays the sanitized Any. Getting this
        // wrong would substitute Seq's Int into a variable that isn't Seq's.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [s@(Seq Int)] (nth s 0)))").unwrap();
        assert_eq!(lisp.eval("(f (first (list (list 7 8) \"ab\")))").unwrap(), "7");
        let dests = bounded_clone_method_dests(&lisp);
        assert_eq!(dests, vec!["Any"],
            "an unrelated protocol's variable must not bind to Seq's argument");
        assert_eq!(lisp.eval("(nth [7 8] 1)").unwrap(), "8", "nth itself still works");
    }

    #[test]
    fn test_protocol_bound_typing_flows_downstream() {
        // The point of the phase: the generic body types WITHOUT waiting for
        // a concrete clone, so an arithmetic use of (first s) is checkable.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [s@(Seq Int)] (+ (first s) 1)))").unwrap();
        assert_eq!(lisp.eval("(f (list 4 5))").unwrap(), "5");
        let mut chars = new_bare();
        chars.eval("(def g (fn [s@(Seq Char)] (first s)))").unwrap();
        assert_eq!(chars.eval(r#"(g "hi")"#).unwrap(), "\\h");
    }

    #[test]
    fn test_protocol_typed_receiver_is_truthiness_tested_at_runtime() {
        // A bound says which methods resolve, never which tag arrived — and
        // nil-punning means a (Seq T) may be nil. `(if s …)` in a bounded
        // body must therefore emit the runtime test, not a static answer.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [s@(Seq Int)] (if (empty? s) 0 (first s))))").unwrap();
        assert_eq!(lisp.eval("(f (list 3))").unwrap(), "3");
        assert_eq!(lisp.eval("(f nil)").unwrap(), "0");
    }

    // --- Native arrays (native-arrays.md Phase A) --------------------------
    // Fixed-length contiguous MUTABLE buffers of unboxed scalars — the
    // Java-arrays-in-Clojure role. Not a collection: identity equality, no
    // seq (NoMethod is the designed error), count only. The payoff gate is
    // the unboxed-loop oracle below.

    #[test]
    fn test_array_construction_and_access() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(make-array Int 3)").unwrap(), "#array<Int>[0 0 0 : 3]");
        assert_eq!(lisp.eval("(array Int 1 2 3)").unwrap(), "#array<Int>[1 2 3 : 3]");
        // From a collection, widening Int→Float on the way in.
        assert_eq!(lisp.eval("(array Float [1 2 3])").unwrap(), "#array<Float>[1.0 2.0 3.0 : 3]");
        assert_eq!(lisp.eval("(aget (array Int 4 5 6) 1)").unwrap(), "5");
        assert_eq!(lisp.eval("(alength (make-array Float 100))").unwrap(), "100");
        // Mutation — the language's first mutable value; aset! returns the value.
        assert_eq!(lisp.eval("(let [a (make-array Int 3)] (do (aset! a 0 42) (aget a 0)))").unwrap(), "42");
        // Widening store into a Float array.
        assert_eq!(lisp.eval("(let [a (make-array Float 1)] (do (aset! a 0 7) (aget a 0)))").unwrap(), "7.0");
        // Array → vector escape (boxes, copies).
        assert_eq!(lisp.eval("(vec (array Int 7 8))").unwrap(), "[7 8]");
        // Display truncates long arrays.
        assert_eq!(lisp.eval("(make-array Int 20)").unwrap(),
            "#array<Int>[0 0 0 0 0 0 0 0 … : 20]");
    }

    #[test]
    fn test_array_errors_and_non_collection_stance() {
        let mut lisp = new_bare();
        let e = lisp.eval("(aget (array Int 1) 5)").unwrap_err().to_string();
        assert!(e.contains("out of bounds"), "got: {e}");
        let e = lisp.eval("(aset! (array Int 1) 0 1.5)").unwrap_err().to_string();
        assert!(e.contains("widening only") || e.contains("cannot store"), "got: {e}");
        let e = lisp.eval("(array String 1)").unwrap_err().to_string();
        assert!(e.contains("unboxed scalar"), "got: {e}");
        let e = lisp.eval("(make-array Int -1)").unwrap_err().to_string();
        assert!(e.contains("negative length"), "got: {e}");
        // NOT seqable — the two-level key names the type in the error.
        let e = lisp.eval("(first (make-array Int 2))").unwrap_err().to_string();
        assert!(e.contains("Array<Int>"), "got: {e}");
        // Identity equality, not structural (mutable value).
        assert_eq!(lisp.eval("(= (array Int 1) (array Int 1))").unwrap(), "false");
        assert_eq!(lisp.eval("(let [a (array Int 1)] (= a a))").unwrap(), "true");
        // count works (O(1) arm).
        assert_eq!(lisp.eval("(count (make-array Int 9))").unwrap(), "9");
        // Session alive after all of the above.
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn test_array_loop_specializes_unboxed() {
        // THE honest benchmark shape from the proposal: fill + sum over
        // (Array Float), recursion in tail position, annotated params.
        let mut lisp = new_bare();
        lisp.eval("(def fill! (fn [a@(Array Float) i@Int] (if (< i (alength a)) (do (aset! a i (* 1.5 i)) (fill! a (+ i 1))) a)))").unwrap();
        lisp.eval("(def sum-arr (fn [a@(Array Float) i@Int acc@Float] (if (< i (alength a)) (sum-arr a (+ i 1) (+ acc (aget a i))) acc)))").unwrap();
        lisp.eval("(def v (make-array Float 1000))").unwrap();
        lisp.eval("(fill! v 0)").unwrap();
        assert_eq!(lisp.eval("(sum-arr v 0 0.0)").unwrap(), "749250.0");

        // Zero-alloc gate, structurally: the Array(Float) sum clone has NO
        // Box instructions (boxing is what allocates) and its ArrayGet dest
        // is Float — a native f64 load in a register.
        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
        // The CANONICAL clone (native Float return) — an AllBoxed-ABI sibling
        // may exist for indirect paths and legitimately boxes its return;
        // cs.functions is a HashMap, so pin the ABI instead of taking the
        // first match.
        let clone = cs.functions.values()
            .find(|f| f.params.len() == 3
                && *f.params[0].ty() == Type::Array(Box::new(Type::Float))
                && f.return_type == Type::Float
                && f.blocks.iter().flat_map(|bb| bb.instructions.iter())
                    .any(|i| matches!(i, crate::ir::instructions::Instruction::ArrayGet { .. })))
            .expect("a canonical Array<Float> sum clone must exist");
        let has_box = clone.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .any(|i| matches!(i, crate::ir::instructions::Instruction::Box { .. }));
        assert!(!has_box, "the unboxed loop must not box:\n{clone}");
        let aget_dest_is_native_float = clone.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .filter_map(|i| match i {
                crate::ir::instructions::Instruction::ArrayGet { dest, .. } => Some(dest),
                _ => None,
            })
            .all(|d| d.ty.ty == Type::Float && d.ty.rep == crate::ir::ir_types::Rep::Native);
        assert!(aget_dest_is_native_float, "aget must load a native f64:\n{clone}");
        assert_eq!(clone.return_type, Type::Float, "the loop returns native Float");
    }

    #[test]
    fn test_array_through_hof_specializes_element_typed() {
        // The two-level (TAG_ARRAY, elem_tag) dispatch key: an unannotated
        // fn reached indirectly specializes PER ELEMENT TYPE, not to a
        // useless Array(Any).
        let mut lisp = new_lisp();
        lisp.eval("(def alen2 (fn [a] (alength a)))").unwrap();
        assert_eq!(lisp.eval("(map alen2 (list (make-array Int 4) (make-array Float 7)))").unwrap(), "(4 7)");
        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
        let elem_typed_clones = cs.functions.values()
            .filter(|f| f.params.len() == 1
                && matches!(f.params[0].ty(), Type::Array(e)
                    if matches!(e.as_ref(), Type::Int | Type::Float)))
            .count();
        assert!(elem_typed_clones >= 2,
            "expected Array<Int> and Array<Float> clones, found {elem_typed_clones}");
    }

    #[test]
    fn test_trapping_instruction_inside_if_branch() {
        // Regression for the phi-predecessor bug the array loop exposed
        // (latent since Phase R): a trapping instruction (checked bounds /
        // tag) splits its LLVM block, and the phi cited the pre-split block.
        let mut lisp = new_bare();
        lisp.eval("(def g (fn [a@(Array Float) i@Int] (if (< i 2) (aget a i) 7.5)))").unwrap();
        assert_eq!(lisp.eval("(g (array Float 1.5 2.5) 0)").unwrap(), "1.5");
        assert_eq!(lisp.eval("(g (array Float 1.5 2.5) 5)").unwrap(), "7.5");
    }

    #[test]
    fn test_phi_over_mixed_representations_of_one_type() {
        // Regression for the mixed-REP phi (unmasked by the fix above): an
        // `if` whose branches produce the SAME type in DIFFERENT machine
        // forms — a boxed field/element load against a native literal. The
        // phi-input pass keyed on types, saw a plain `Int` phi whose
        // canonical rep is native, and skipped it; LLVM then rejected
        // "PHI node operands are not the same type".
        let mut lisp = new_bare();
        lisp.eval("(deftype P [x@Int])").unwrap();
        lisp.eval("(def g (fn [p@P i@Int] (if (< i 2) (.x p) 7)))").unwrap();
        assert_eq!(lisp.eval("(g (P. 5) 0)").unwrap(), "5", "boxed RecordGet branch");
        assert_eq!(lisp.eval("(g (P. 5) 9)").unwrap(), "7", "native literal branch");

        // The same shape through a collection op — `(first xs)` is honest
        // `Int^boxed`, the literal is native. This one is plain idiomatic
        // Lisp, which is how long-lived the bug was.
        // `(if (seq xs) …)`: a bare `xs` is statically true since phase 2, and
        // `(first xs)` on an empty one traps since 3b — so the guard has to
        // test the seq for BOTH halves of the shape to still be exercised.
        lisp.eval("(def h (fn [xs] (if (empty? xs) 0 (first xs))))").unwrap();
        assert_eq!(lisp.eval("(h (list 3))").unwrap(), "3");
        assert_eq!(lisp.eval("(h nil)").unwrap(), "0");
    }

    // --- SP2: strings are seqs (StrSeq), maps/sets seq as entries ---------
    // A string is its OWN seq ((seq s) = s, like a list); stepping hands off
    // to StrSeq, a byte-offset cursor over char-at/char-width. Chars are the
    // elements. Maps/sets seq by materializing (entries as 2-vectors — the
    // seq-protocol q3 lean); a true O(1) map cursor over imbl isn't
    // representable as a userland record, so materializing is deliberate.

    #[test]
    fn test_char_primitives() {
        assert_result(r#"(char-at "abc" 0)"#, r"\a");
        // A miss TRAPS at the bare arity (§3.1) and answers the default at
        // the 3-arity — these two lines used to be one line answering nil.
        assert!(new_bare().eval(r#"(char-at "abc" 3)"#).is_err());
        assert_result(r#"(char-at "abc" 3 nil)"#, "nil");
        // Byte offsets: é is 2 bytes; offset 1 decodes it, offset 2 is
        // mid-sequence → a miss (the documented non-boundary contract).
        assert_result(r#"(char-at "héllo" 1)"#, r"\é");
        assert!(new_bare().eval(r#"(char-at "héllo" 2)"#).is_err());
        assert_result(r#"(char-at "héllo" 2 nil)"#, "nil");
        assert_result(r"(char-int \a)", "97");
        assert_result(r#"(char-int (char-at "héllo" 1))"#, "233");
        // count of a string is CHARS now, not bytes.
        assert_result(r#"(count "héllo")"#, "5");
        // nth on a string is char-indexed (agrees with count/seq).
        assert_result(r#"(nth "héllo" 1)"#, r"\é");
        assert!(new_bare().eval(r#"(nth "abc" 9)"#).is_err());
        assert_result(r#"(nth "abc" 9 nil)"#, "nil");
    }

    #[test]
    fn test_the_seq_of_a_string_is_a_cursor_over_its_chars() {
        let mut lisp = new_bare();
        // As in Clojure: a seq of chars, `=` to the list of them, which the
        // string itself is not.
        assert_eq!(lisp.eval(r#"(seq "abc")"#).unwrap(), r"(\a \b \c)");
        assert_eq!(lisp.eval(r#"(type (seq "abc"))"#).unwrap(), ":StrSeq");
        assert_eq!(lisp.eval(r#"(= (seq "ab") (list \a \b))"#).unwrap(), "true");
        assert_eq!(lisp.eval(r#"(= "ab" (list \a \b))"#).unwrap(), "false");
        assert_eq!(lisp.eval(r#"(= (seq "ab") "ab")"#).unwrap(), "false");
        // Total: the seq of an empty string is an empty seq.
        assert_eq!(lisp.eval(r#"(seq "")"#).unwrap(), "()");
        assert_eq!(lisp.eval(r#"(empty? (seq ""))"#).unwrap(), "true");
        assert_eq!(lisp.eval(r#"(empty? "")"#).unwrap(), "true");
        assert_eq!(lisp.eval(r#"(first "abc")"#).unwrap(), r"\a");
        // rest hands off to the StrSeq cursor, shown as remaining chars.
        assert_eq!(lisp.eval(r#"(rest "abc")"#).unwrap(), r"(\b \c)");
        assert_eq!(lisp.eval(r#"(first (rest (rest "abc")))"#).unwrap(), r"\c");
        // Total: an exhausted StrSeq, which shows as `()`; `empty?` reports it
        // (`seq` is total too, so it answers the seq itself, not nil).
        assert_eq!(lisp.eval(r#"(rest (rest (rest "abc")))"#).unwrap(), "()");
        assert_eq!(lisp.eval(r#"(empty? (rest (rest (rest "abc"))))"#).unwrap(), "true");
        // Multibyte stepping: count walks chars from the cursor.
        assert_eq!(lisp.eval(r#"(count (rest "héllo"))"#).unwrap(), "4");
        assert_eq!(lisp.eval(r#"(str (rest "abc"))"#).unwrap(), r"(\b \c)");
    }

    #[test]
    fn test_sp2_exit_criterion_banana_through_the_generic_prelude() {
        // THE SP2 exit gate from the plan doc.
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval(r#"(count (filter (fn [c] (= c \a)) "banana"))"#).unwrap(), "3");
        // And the rest of the prelude steppers over strings.
        assert_eq!(lisp.eval(r#"(map (fn [c] (char-int c)) "héllo")"#).unwrap(),
            "(104 233 108 108 111)");
        assert_eq!(lisp.eval(r#"(take 2 "banana")"#).unwrap(), r"(\b \a)");
        assert_eq!(lisp.eval(r#"(reverse "abc")"#).unwrap(), r"(\c \b \a)");
    }

    #[test]
    fn test_maps_and_sets_seq_as_materialized_entries() {
        let mut lisp = new_lisp();
        // Entry ORDER is a per-process hash-seed artifact (imbl HashMap uses
        // RandomState) — assert order-agnostically.
        let entries = lisp.eval("(seq {:a 1 :b 2})").unwrap();
        assert!(entries == "([:a 1] [:b 2])" || entries == "([:b 2] [:a 1])", "got: {entries}");
        assert_eq!(lisp.eval("(first (seq {:a 1}))").unwrap(), "[:a 1]");
        // `seq` is TOTAL: an empty collection yields the EMPTY seq, not nil,
        // and `empty?` is the question. That is what keeps its result type
        // concrete (`List<T>`, not `(? …)`), which is what lets a walk's
        // helper monomorphize.
        assert_eq!(lisp.eval("(seq {})").unwrap(), "()");
        assert_eq!(lisp.eval("(seq #{})").unwrap(), "()");
        assert_eq!(lisp.eval("(empty? (seq {}))").unwrap(), "true");
        // Entries are real 2-vectors: nth into them through a HOF; sum is
        // order-independent by construction.
        assert_eq!(lisp.eval("(sum (map (fn [e] (nth e 1)) {:a 1 :b 2}))").unwrap(), "3");
        assert_eq!(lisp.eval("(sum (seq #{1 2 3}))").unwrap(), "6");
    }

    // --- str (Show groundwork, commit 1) ----------------------------------

    #[test]
    fn test_str_concatenates_display_forms() {
        assert_result("(str)", "");
        assert_result("(str 42)", "42");
        // Clojure semantics: nil ⇒ "", Char is its raw character (not \\a),
        // strings unquoted, keywords keep the colon.
        assert_result(r#"(str 1 "-" 2.5 " " :k nil \a true)"#, "1-2.5 :katrue");
        assert_result("(str (list 1 2) [3])", "(1 2)[3]");
        // The result is a real string: ops compose.
        assert_result(r#"(count (str \a \b))"#, "2");
        // Native operands box by representation (the SP0 boxed_operand rule —
        // a native Float/Char must not be minted as an Int box).
        assert_result("(str (+ 1 2) (+ 0.5 1.0))", "31.5");
    }

    #[test]
    fn test_str_through_a_hof() {
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval(r#"(map (fn [x] (str "n=" x)) (list 1 2))"#).unwrap(), "(n=1 n=2)");
    }

    // --- Show protocol (commit 2) ------------------------------------------
    // core.tlsp declares (defprotocol Show (show [x] String)); the TAG_RECORD
    // display arm consults the method table (through ACTIVE_TANTALISP + the
    // dispatch cache) before the default #Name{…} form. No catch-all row:
    // types without an impl keep the Rust default.

    #[test]
    fn test_constructor_call_surfaces() {
        // Clojure surface (user decision 2026-08-09): (Point. 1 2) is the
        // canonical constructor call, (new Point 1 2) the explicit form.
        // The bare (Point 1 2) binding stays as the value-position factory
        // fn (Clojure's ->Point role) — (map Point xs) works.
        let mut lisp = new_lisp();
        lisp.eval("(deftype Pt2 [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(Pt2. 1 2)").unwrap(), "#Pt2{:x 1 :y 2}");
        assert_eq!(lisp.eval("(new Pt2 1 2)").unwrap(), "#Pt2{:x 1 :y 2}");
        assert_eq!(lisp.eval("(Pt2 1 2)").unwrap(), "#Pt2{:x 1 :y 2}");
        assert_eq!(lisp.eval("(.x (Pt2. 7 8))").unwrap(), "7");
        assert_eq!(lisp.eval("(= (Pt2. 1 2) (new Pt2 1 2))").unwrap(), "true");
        assert_eq!(lisp.eval("(map (fn [n] (Pt2. n n)) (list 1))").unwrap(), "(#Pt2{:x 1 :y 1})");
        // Error shapes: unknown type, non-record, malformed new.
        let e = lisp.eval("(Nope. 1)").unwrap_err().to_string();
        assert!(e.contains("unknown type 'Nope'"), "got: {e}");
        let e = lisp.eval("(new Nope 1)").unwrap_err().to_string();
        assert!(e.contains("unknown type 'Nope'"), "got: {e}");
        let e = lisp.eval("(Int. 1)").unwrap_err().to_string();
        assert!(e.contains("not a record or struct type"), "got: {e}");
        let e = lisp.eval("(new 5 1)").unwrap_err().to_string();
        assert!(e.contains("expected (new TypeName"), "got: {e}");
    }

    #[test]
    fn test_show_impl_drives_every_display_site() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval(r#"(extend-type Point Show (show [p] (str "Point(" (.x p) ", " (.y p) ")")))"#).unwrap();
        // REPL result display.
        assert_eq!(lisp.eval("(Point 1 2)").unwrap(), "Point(1, 2)");
        // str builds display forms — records included.
        assert_eq!(lisp.eval(r#"(str "p=" (Point 5 6))"#).unwrap(), "p=Point(5, 6)");
        // Nested inside a collection's display.
        assert_eq!(lisp.eval("(list (Point 7 8) 9)").unwrap(), "(Point(7, 8) 9)");
        // println routes through the same display fn (returns nil; stdout
        // itself is covered by the shared lisp_val_to_display_string path).
        assert_eq!(lisp.eval("(println (Point 3 4))").unwrap(), "nil");
    }

    #[test]
    fn test_show_static_and_dynamic_calls() {
        let mut lisp = new_lisp(); // map needs the prelude
        lisp.eval("(deftype Pt [x@Int])").unwrap();
        lisp.eval(r#"(extend-type Pt Show (show [p] (str "Pt" (.x p))))"#).unwrap();
        // Direct call — static resolution to the impl.
        assert_eq!(lisp.eval("(show (Pt 1))").unwrap(), "Pt1");
        // As a value through a HOF — dynamic dispatch on the runtime type_id.
        assert_eq!(lisp.eval("(map show (list (Pt 1) (Pt 2)))").unwrap(), "(Pt1 Pt2)");
        // No impl for the arg type — graceful method error, not a crash.
        let err = lisp.eval("(show 42)").unwrap_err().to_string();
        assert!(err.contains("show"), "unexpected error: {err}");
    }

    #[test]
    fn test_record_without_show_impl_keeps_default_display() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Bare [a@Int])").unwrap();
        assert_eq!(lisp.eval("(Bare 42)").unwrap(), "#Bare{:a 42}");
        // An impl registered on a LATER line takes over (per-line method
        // dispatch cache invalidation + per-display resolution check).
        lisp.eval(r#"(extend-type Bare Show (show [b] (str "bare:" (.a b))))"#).unwrap();
        assert_eq!(lisp.eval("(Bare 42)").unwrap(), "bare:42");
    }

    #[test]
    fn test_show_impls_compose_across_nested_records() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Inner [v@Int])").unwrap();
        lisp.eval(r#"(extend-type Inner Show (show [x] (str "<" (.v x) ">")))"#).unwrap();
        lisp.eval("(deftype Outer [i])").unwrap();
        lisp.eval(r#"(extend-type Outer Show (show [x] (str "O[" (.i x) "]")))"#).unwrap();
        // The outer impl's str of the inner record uses the INNER impl — the
        // re-entrancy guard is per-value, not a global bool.
        assert_eq!(lisp.eval("(Outer (Inner 5))").unwrap(), "O[<5>]");
    }

    #[test]
    fn test_show_impl_that_prints_its_receiver_terminates() {
        // (println x) inside x's own show would recurse through the display
        // hook forever; the in-flight guard makes the inner display use the
        // default form instead.
        let mut lisp = new_bare();
        lisp.eval("(deftype Loud [n@Int])").unwrap();
        lisp.eval(r#"(extend-type Loud Show (show [x] (do (println x) (str "Loud-" (.n x)))))"#).unwrap();
        assert_eq!(lisp.eval("(Loud 7)").unwrap(), "Loud-7");
    }

    #[test]
    fn test_failing_show_impl_falls_back_and_does_not_poison_the_session() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Odd [n])").unwrap();
        // Compiles (n is Any) but fails at display time: car of an Int.
        lisp.eval("(extend-type Odd Show (show [x] (car (.n x))))").unwrap();
        // Fallback to the default form; the impl's runtime error is logged,
        // not surfaced as this eval's error…
        assert_eq!(lisp.eval("(Odd 42)").unwrap(), "#Odd{:n 42}");
        // …and the error slot is clean for the next eval.
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    // --- fn-level varargs: (fn [x & xs] …) --------------------------------
    // The rest args pack into a list at the CALL boundary: build-time in
    // emit_call when the callee identity is known (inference then sees the
    // packed shape and can specialize the rest-list), at runtime in
    // runtime_specialize_and_call via the DispatchCache vararg table for
    // indirect calls. Raw-shape calls to variadic callees are never
    // monomorphized (the Call's `packed` flag is the discriminator — arity
    // guessing is ambiguous for rest-only fns).

    #[test]
    fn test_varargs_direct_calls_pack_at_build_time() {
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x & xs] (cons x xs)))").unwrap();
        assert_eq!(lisp.eval("(f 1 2 3)").unwrap(), "(1 2 3)");
        assert_eq!(lisp.eval("(f 1)").unwrap(), "(1)", "empty rest binds (); cons onto ()");
        lisp.eval("(def h (fn [a b & r] (count r)))").unwrap();
        assert_eq!(lisp.eval("(h 1 2)").unwrap(), "0", "count () = 0");
        assert_eq!(lisp.eval("(h 1 2 3 4 5)").unwrap(), "3");
        // Rest-only.
        lisp.eval("(def g (fn [& xs] xs))").unwrap();
        // `()` since phase 2, not nil: the rest param is declared `List<Any>`
        // and nil is no longer a list, so binding nil is a TYPE ERROR now.
        // Everything that reads it answers the same — (count ()) is 0,
        // (cons x ()) is (x), (seq ()) is nil.
        assert_eq!(lisp.eval("(g)").unwrap(), "()");
        assert_eq!(lisp.eval("(g 7 8)").unwrap(), "(7 8)");
    }

    #[test]
    fn test_varargs_through_hofs_pack_at_runtime() {
        // Indirect calls (unknown identity in the HOF body): the runtime
        // packs by the callee's registered fixed arity. Rest-only lambdas
        // are the ambiguous shape that killed arity-guessing.
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(map (fn [& xs] (first xs)) (list 10 20))").unwrap(), "(10 20)");
        assert_eq!(lisp.eval("(map (fn [x & xs] x) (list 10 20))").unwrap(), "(10 20)");
        lisp.eval("(def vs (fn [& xs] xs))").unwrap();
        assert_eq!(lisp.eval("(map vs (list 1 2))").unwrap(), "((1) (2))");
    }

    #[test]
    fn test_varargs_error_paths() {
        let mut lisp = new_bare();
        lisp.eval("(def h (fn [a b & r] r))").unwrap();
        let err = lisp.eval("(h 1)").unwrap_err().to_string();
        assert!(err.contains("at least 2"), "got: {err}");
        assert_eq!(lisp.eval("(h 1 2 3)").unwrap(), "(3)", "session survives the arity error");
        // Malformed rest markers are reader-level errors.
        assert!(new_bare().eval("(fn [x & y & z] 1)").unwrap_err()
            .to_string().contains("exactly once"));
        assert!(new_bare().eval("(fn [& ] 1)").is_err());
    }

    #[test]
    fn test_varargs_in_the_evaluator_via_macro_expansion() {
        // Macro bodies evaluate through the INTERPRETER even in JIT mode —
        // the evaluator's lambda arm needs the same & support (backend
        // parity where it actually bites).
        let mut lisp = new_bare();
        lisp.eval("(defmacro m [] (cons 'list ((fn [x & xs] (cons x xs)) 1 2 3)))").unwrap();
        assert_eq!(lisp.eval("(m)").unwrap(), "(1 2 3)");
    }

    // --- SP1 c5: the headline tests --------------------------------------

    #[test]
    fn test_range3_flows_through_the_unmodified_prelude() {
        // THE payoff the whole series aimed at: a userland record
        // implementing Seqable+Seq works with the prelude's map/filter/
        // reduce/sum/take EXACTLY as written — their (seq coll) entry and
        // nil-punning (if s …) recursion resolve through the method table.
        let mut lisp = new_lisp();
        lisp.eval("(deftype Range3 [n@Int limit@Int])").unwrap();
        // A user seq type on the TOTAL protocol: `seq` and `rest` always
        // answer a seq, `empty?` is the question, `first` is the access. This
        // is the shape any user type must now take, so it doubles as the
        // documentation of the contract.
        lisp.eval("(extend-type Range3 (Seqable Int) (seq [r] r))").unwrap();
        lisp.eval("(extend-type Range3 (Seq Int) (first [r] (.n r)) (rest [r] (Range3. (+ (.n r) 3) (.limit r))) (empty? [r] (>= (.n r) (.limit r))))").unwrap();
        assert_eq!(lisp.eval("(map (fn [x] (* x 10)) (Range3 0 10))").unwrap(), "(0 30 60 90)");
        assert_eq!(lisp.eval("(filter (fn [x] (> x 2)) (Range3 0 10))").unwrap(), "(3 6 9)");
        assert_eq!(lisp.eval("(reduce + 0 (Range3 0 10))").unwrap(), "18");
        assert_eq!(lisp.eval("(sum (Range3 0 10))").unwrap(), "18");
        // take bounds an unbounded-ish range — laziness not required, the
        // nil-punning rest just stops the walk.
        assert_eq!(lisp.eval("(take 2 (Range3 0 100))").unwrap(), "(0 3)");
    }

    #[test]
    fn test_sum_ints_specializes_to_a_statically_dispatched_loop() {
        // The c1+c2 composition, structurally: called on List(Int), the
        // sum-ints clone must have (a) the concrete List<Int> param, (b) NO
        // MethodCall left in its body — first/rest resolved statically to
        // the intrinsic rows and were rewritten to PrimOps — and (c) a
        // native Int return (the unboxed loop).
        let mut lisp = new_bare();
        lisp.eval("(def sum-ints (fn [xs] (if (empty? xs) 0 (+ (first xs) (sum-ints (rest xs))))))").unwrap();
        assert_eq!(lisp.eval("(sum-ints (list 1 2 3))").unwrap(), "6");

        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
        let clone = cs.functions.values()
            .find(|f| cs.clone_origins.contains_key(&f.id)
                && f.params.len() == 1
                && *f.params[0].ty() == Type::list(Type::Int))
            .expect("a clone specialized on List<Int> must exist");
        let has_method_call = clone.blocks.iter()
            .flat_map(|bb| bb.instructions.iter())
            .any(|i| matches!(i, crate::ir::instructions::Instruction::MethodCall { .. }));
        assert!(!has_method_call,
            "first/rest must resolve statically in the List<Int> clone:\n{clone}");
        assert_eq!(clone.return_type, Type::Int, "the loop's return must be native Int");
    }

    #[test]
    fn test_seq_on_vector_is_a_vecseq_that_prints_as_a_list() {
        // THE SP2-opener flip (un-defers c3 option b, unblocked by Show):
        // (seq v) is an O(1) VecSeq, not an O(n) materialized list — and its
        // Show impl keeps the seq printing as its elements, not as a record.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(seq [1 2 3])").unwrap(), "(1 2 3)");
        assert_eq!(lisp.eval("(.idx (seq [1 2 3]))").unwrap(), "0", "a VecSeq record, not a list");
        // `seq` is TOTAL: an empty vector yields an EMPTY VecSeq cursor, shown
        // as `()`, not nil. `empty?` is the question.
        assert_eq!(lisp.eval("(seq [])").unwrap(), "()");
        assert_eq!(lisp.eval("(empty? (seq []))").unwrap(), "true");
        // Stepping: `rest` is TOTAL too — an exhausted VecSeq, shown as `()`.
        assert_eq!(lisp.eval("(rest (seq [7]))").unwrap(), "()");
        assert_eq!(lisp.eval("(empty? (rest (seq [7])))").unwrap(), "true");
        assert_eq!(lisp.eval("(first (rest (seq [7 8])))").unwrap(), "8");
        // Display forms inside a shown seq match list display.
        assert_eq!(lisp.eval(r#"(seq [[1] "a" :k])"#).unwrap(), "([1] a :k)");
        // str goes through the same show impl.
        assert_eq!(lisp.eval("(str (seq [1 2]))").unwrap(), "(1 2)");
    }

    #[test]
    fn test_prelude_helpers_walk_vectors_through_vecseq() {
        // The flip's payoff gate: every prelude stepper still works on
        // vectors, now stepping a VecSeq instead of a materialized list.
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(map (fn [x] (* x 2)) [1 2 3])").unwrap(), "(2 4 6)");
        assert_eq!(lisp.eval("(filter (fn [x] (> x 1)) [1 2 3])").unwrap(), "(2 3)");
        assert_eq!(lisp.eval("(reduce + 0 [1 2 3])").unwrap(), "6");
        assert_eq!(lisp.eval("(sum [1 2 3 4])").unwrap(), "10");
        assert_eq!(lisp.eval("(take 2 [5 6 7])").unwrap(), "(5 6)");
        assert_eq!(lisp.eval("(reverse [1 2 3])").unwrap(), "(3 2 1)");
        assert_eq!(lisp.eval("(count (seq [1 2 3]))").unwrap(), "3");
    }

    #[test]
    fn a_self_call_whose_any_argument_is_not_a_self_call_result_stays_dynamic() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Link [head tail])").unwrap();
        lisp.eval("(extend-type Link (Seq Any) (first [c] (.head c)) (rest [c] (.tail c)) (empty? [c] false))").unwrap();
        lisp.eval("(def walk-list (fn [s] (if (empty? s) '() (cons (first s) (walk-list (rest s))))))").unwrap();
        assert_eq!(lisp.eval("(walk-list (Link. 1 (Link. 2 (list 3 4))))").unwrap(), "(1 2 3 4)");
        lisp.eval("(def tak (fn [x y z] (if (< y x) (tak (tak (- x 1) y z) (tak (- y 1) z x) (tak (- z 1) x y)) z)))").unwrap();
        assert_eq!(lisp.eval("(tak 6 4 2)").unwrap(), "3");
    }

    #[test]
    fn test_self_recursive_call_with_widened_arg_stays_dynamic() {
        // Regression (found by the flip, pre-existing): a record-monomorphized
        // clone's SELF-recursive call whose arg widened to `(? Record)` was
        // unconditionally rewritten DirectCall-to-self; normalize_call_args
        // then turned the Union→Record mismatch into a checked assert that
        // died on the nil arm ("type assertion failed — tag 4, expected 15").
        // rewrite_calls now gates the self arm on args-fit-params, so the
        // call stays dynamic and runtime tag dispatch takes the nil to its
        // own specialization.
        let mut lisp = new_bare();
        //
        // The widening vehicle is `rest`, which is still `(? (Seq T))`, and
        // the walk is guarded on the SEQ rather than on `(first s)`: `first`
        // declares `T` and traps since phase 3b, so an impl returning nil
        // from it — and a caller testing that nil — is no longer how anything
        // is written. What the regression is about is untouched: `(rest s)`
        // is `(? R)`, and that is what reaches the self-call.
        lisp.eval("(deftype R [n@Int limit@Int])").unwrap();
        lisp.eval("(extend-type R (Seq Int) (first [r] (.n r)) (rest [r] (if (< (+ (.n r) 1) (.limit r)) (R (+ (.n r) 1) (.limit r)) nil)))").unwrap();
        lisp.eval("(def rsum (fn [s] (if s (+ (first s) (rsum (rest s))) 0)))").unwrap();
        assert_eq!(lisp.eval("(rsum (R 0 4))").unwrap(), "6"); // 0+1+2+3
        // The fitting shape keeps its DirectCall: plain Int self-recursion
        // still specializes (smoke — fib-shaped).
        lisp.eval("(def fact (fn [n] (if (<= n 1) 1 (* n (fact (- n 1))))))").unwrap();
        assert_eq!(lisp.eval("(fact 10)").unwrap(), "3628800");
    }

    #[test]
    fn test_line_comments_lex() {
        // core.tlsp forced the long-standing TODO: `;` comments.
        assert_result("(+ 1 ; inline comment\n 2) ; trailing", "3");
        assert_result("; leading comment\n42", "42");
        assert_result("(count \"a;b\")", "3"); // ; inside a string is content
    }

    // --- protocols: static dispatch (Phase P commit 3) -----------------------

    const PROTO_SETUP: [&str; 5] = [
        "(deftype Point [x@Int y@Int])",
        "(deftype Circ [r@Int])",
        "(defprotocol Area (area [s]))",
        "(extend-type Point Area (area [p] (* (.x p) (.y p))))",
        "(extend-type Circ Area (area [c] (* 3 (* (.r c) (.r c)))))",
    ];

    fn proto_lisp() -> Tantalisp<'static> {
        let mut lisp = new_bare();
        for form in PROTO_SETUP { lisp.eval(form).unwrap(); }
        lisp
    }

    #[test]
    fn test_protocol_static_dispatch_selects_by_receiver_type() {
        let mut lisp = proto_lisp();
        assert_eq!(lisp.eval("(area (Point 3 4))").unwrap(), "12");
        assert_eq!(lisp.eval("(area (Circ 2))").unwrap(), "12");
    }

    #[test]
    fn test_protocol_impl_returns_participate_in_arithmetic() {
        // The §4.2 property: the caller sees the impl's INFERRED return type
        // (Int here), not the declared contract — native arithmetic follows.
        let mut lisp = proto_lisp();
        assert_eq!(lisp.eval("(+ (area (Point 2 5)) 1)").unwrap(), "11");
    }

    #[test]
    fn test_protocol_no_method_is_a_graceful_error() {
        // A statically-visible miss stays a DYNAMIC call that errors cleanly
        // at runtime — deliberately NOT a compile-time bail: an error thrown
        // mid-analysis poisons the persistent specialization cache (the
        // half-analyzed clone survives into the next line).
        let mut lisp = proto_lisp();
        let err = lisp.eval("(area 5)").unwrap_err().to_string();
        assert!(err.contains("no method"), "got: {err}");
        assert!(err.contains("Int"), "must name the failing type; got: {err}");
        assert_eq!(lisp.eval("(area (Point 1 1))").unwrap(), "1", "session survives");
    }

    #[test]
    fn test_protocol_impl_bodies_are_fully_typed() {
        // The impl receiver is typed as the implementing record, so nested
        // field access and recursion through protocol methods work.
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        lisp.eval("(deftype Line [a@Point b@Point])").unwrap();
        lisp.eval("(defprotocol Width (width [s]))").unwrap();
        lisp.eval("(extend-type Line Width (width [l] (- (.x (.b l)) (.x (.a l)))))").unwrap();
        assert_eq!(lisp.eval("(width (Line (Point 1 0) (Point 9 0)))").unwrap(), "8");
    }

    #[test]
    fn test_protocol_open_extension_over_ground_types() {
        let mut lisp = proto_lisp();
        lisp.eval("(extend-type Int Area (area [n] n))").unwrap();
        assert_eq!(lisp.eval("(area 7)").unwrap(), "7", "ground-type impl dispatches");
        assert_eq!(lisp.eval("(area (Point 3 4))").unwrap(), "12", "record impls unaffected");
    }

    // --- SP1 commit 0: specialization-failure containment --------------------

    #[test]
    fn test_hof_lambda_with_if_branches() {
        // Bug #16 pin (open 2026-07-24, found fixed 2026-08-07 — the records/
        // protocols series closed it unnoticed): a lambda containing `if`
        // passed to a HOF used to produce invalid phi IR in the runtime-
        // specialized clone and ABORT the process at Module::clone.
        let mut lisp = new_lisp();
        assert_eq!(
            lisp.eval("(sum (map (fn [x] (if (> x 2) (* x 10) x)) (list 1 2 3 4)))").unwrap(),
            "73");
        assert_eq!(
            lisp.eval("(filter (fn [x] (if (> x 2) true false)) (list 1 2 3 4))").unwrap(),
            "(3 4)");
        // Mixed-type branches (Int | Float phi) through the same path.
        assert_eq!(
            lisp.eval("(map (fn [x] (if (> x 2) 1.5 x)) (list 1 2 3 4))").unwrap(),
            "(1 2 1.5 1.5)");
        // Nested if, and nil-punning branches.
        assert_eq!(
            lisp.eval("(map (fn [x] (if (> x 2) (if (> x 3) 100 10) x)) (list 1 2 3 4))").unwrap(),
            "(1 2 10 100)");
    }

    #[test]
    fn test_int_plus_float_from_respecialized_call() {
        // The respec.tlsp header bug (2026-07-23): (+ Int Float) where the
        // Float arrives from a runtime-re-specialized indirect call used to
        // panic codegen outright (get_int_operand: "Found FloatValue but
        // expected IntValue"). Found fixed 2026-08-07 — pinned here; the
        // respec benchmark's return-a-list workaround can be retired.
        let mut lisp = new_bare();
        lisp.eval("(def step (fn [a] (+ a 1)))").unwrap();
        lisp.eval("(def gen-loop (fn [f n a] (if (<= n 0) a (gen-loop f (- n 1) (f a)))))").unwrap();
        assert_eq!(lisp.eval("(+ (gen-loop step 20 0) (gen-loop step 20 0.0))").unwrap(), "40.0");
    }

    #[test]
    fn test_failed_specialization_does_not_poison_the_module() {
        // An Err mid-emission must leave no trace of the failed batch: the
        // clones are evicted from the emitted set, `cs.functions` and the
        // spec cache, so the same specialization can be requested again and
        // the session keeps working. Without the eviction in
        // `emit_function_batch` the retry below answers "Symbols not found".
        // The failure is forced by `fail_next_emission`, which bails inside
        // `emit_fn_body` once the function's blocks exist.
        let mut lisp = new_bare();
        lisp.eval("(def brk (fn [f] (cons 1 (f))))").unwrap();

        {
            let Tantalisp { namespaces, backend, .. } = &mut lisp;
            let Backend::Jit { codegen, cs, jit } = backend else { panic!("JIT expected") };
            let fid = cs.lookup_global_binding(&namespaces.resolve("brk").unwrap())
                .and_then(|b| b.function_id)
                .expect("brk's function must exist");
            let fn_ty = Type::Function { params: vec![], return_type: Box::new(Type::Any) };
            codegen.fail_next_emission = true;
            let err = codegen.specialize_for_types(jit, cs, namespaces, fid, vec![fn_ty.clone()])
                .expect_err("the forced failure must surface");
            assert!(err.to_string().contains("forced emission failure"), "got: {err}");
            assert!(!codegen.fail_next_emission);
            codegen.specialize_for_types(jit, cs, namespaces, fid, vec![fn_ty])
                .expect("the same specialization compiles once nothing forces a failure");
        }

        // Module survived the failed batch: the session keeps working…
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
        // …including the function whose specialization just failed.
        assert_eq!(lisp.eval("(brk (fn [] (list 5)))").unwrap(), "(1 5)");
    }

    #[test]
    fn the_refcount_pass_processes_each_function_once() {
        let mut lisp = new_lisp();
        lisp.eval("(defn twice [x] (* x 2))").unwrap();
        lisp.eval("(defn join [a b] (str a b))").unwrap();
        for _ in 0..5 {
            assert_eq!(lisp.eval("(twice 21)").unwrap(), "42");
            assert_eq!(lisp.eval("(join \"a\" \"b\")").unwrap(), "ab");
            assert_eq!(lisp.eval("(sum (map twice (list 1 2 3)))").unwrap(), "12");
        }
        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
        let repeated: Vec<_> = cs.refcount_passes.iter()
            .filter(|(id, n)| **n > 1 && !cs.functions.get(id).is_some_and(|f| f.is_entry_point()))
            .collect();
        assert!(repeated.is_empty(), "processed more than once: {repeated:?}");
        let entry = cs.entry_fn_id.expect("the last form has an entry function");
        assert!(cs.refcount_passes[&entry] >= 15, "the entry point is processed on every form");
        assert!(!cs.finished_functions.contains(&entry));
        assert!(cs.refcount_passes.len() > 10, "the prelude's functions were counted");
    }

    #[test]
    fn an_evicted_function_leaves_the_finished_set() {
        let mut lisp = new_bare();
        lisp.eval("(def bump (fn [x] (+ x 1)))").unwrap();
        {
            let Backend::Jit { codegen, .. } = &mut lisp.backend else { panic!("JIT expected") };
            codegen.fail_next_emission = true;
        }
        let err = lisp.eval("(bump 1)").expect_err("the forced failure must surface");
        assert!(err.to_string().contains("forced emission failure"), "got: {err}");
        {
            let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
            let stale: Vec<_> = cs.finished_functions.iter()
                .filter(|id| !cs.functions.contains_key(id))
                .collect();
            assert!(stale.is_empty(), "evicted ids still marked finished: {stale:?}");
        }
        assert_eq!(lisp.eval("(bump 1)").unwrap(), "2");
    }

    #[test]
    fn type_application_skips_finished_functions() {
        let mut lisp = new_lisp();
        lisp.eval("(defn twice [x] (* x 2))").unwrap();
        for _ in 0..5 {
            assert_eq!(lisp.eval("(twice 21)").unwrap(), "42");
            assert_eq!(lisp.eval("(sum (map twice (list 1 2 3)))").unwrap(), "12");
        }
        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
        let repeated: Vec<_> = cs.type_applications.iter()
            .filter(|(id, n)| **n > 1 && !cs.functions.get(id).is_some_and(|f| f.is_entry_point()))
            .collect();
        assert!(repeated.is_empty(), "applied more than once: {repeated:?}");
        assert!(cs.type_applications.len() > 10, "the prelude's functions were counted");
    }

    #[test]
    fn the_checking_mode_accepts_an_unchanged_session() {
        let mut lisp = new_lisp();
        lisp.eval("(defn twice [x] (* x 2))").unwrap();
        assert_eq!(lisp.eval("(twice 21)").unwrap(), "42");
        assert_eq!(lisp.eval("(sum (map twice (list 1 2)))").unwrap(), "6");
        let Tantalisp { namespaces, backend, .. } = &mut lisp;
        let Backend::Jit { cs, .. } = backend else { panic!("JIT expected") };
        let finished: Vec<_> = cs.finished_functions.iter().copied().collect();
        crate::ir::type_applicator::TypeApplicator::check_finished(
            cs, namespaces, &std::collections::HashMap::new(), &finished);
    }

    #[test]
    #[should_panic(expected = "TANTALISP_CHECK_FINISHED")]
    fn the_checking_mode_reports_a_fact_that_re_application_would_change() {
        let mut lisp = new_bare();
        lisp.eval("(def bump (fn [x] (+ x 1)))").unwrap();
        assert_eq!(lisp.eval("(bump 1)").unwrap(), "2");
        let Tantalisp { namespaces, backend, .. } = &mut lisp;
        let Backend::Jit { cs, .. } = backend else { panic!("JIT expected") };
        let original = cs.lookup_global_binding(&namespaces.resolve("bump").unwrap())
            .and_then(|b| b.function_id)
            .expect("bump's original");
        assert!(cs.finished_functions.contains(&original));
        let param = cs.functions[&original].params[0].id;
        cs.set_ssa_type(param, Type::String);
        crate::ir::type_applicator::TypeApplicator::check_finished(
            cs, namespaces, &std::collections::HashMap::new(), &[original]);
    }

    #[test]
    fn the_backward_solver_runs_once_per_function_and_mints_nothing() {
        let mut lisp = new_lisp();
        lisp.eval("(defnative cos [x@F64] F64)").unwrap();
        lisp.eval("(def deg (fn [x] (* (cos x) 57.3)))").unwrap();
        lisp.eval("(def open (fn [xs] (first xs)))").unwrap();
        for i in 0..10 {
            assert_eq!(lisp.eval(&format!("(+ {i} 1)")).unwrap(), (i + 1).to_string());
        }
        let Tantalisp { namespaces, backend, .. } = &lisp;
        let Backend::Jit { cs, .. } = backend else { panic!("JIT expected") };
        let originals = cs.functions.iter()
            .filter(|(id, f)| !f.is_entry_point() && !cs.clone_origins.contains_key(id))
            .count();
        assert_eq!(cs.backward_solver_runs as usize, originals);
        assert_eq!(cs.backward_solutions.len(), originals);

        let deg = cs.lookup_global_binding(&namespaces.resolve("deg").unwrap())
            .and_then(|b| b.function_id)
            .expect("deg is a function");
        assert_eq!(cs.backward_solutions[&deg], Some(vec![Type::Float]));
        assert!(!cs.clone_origins.values().any(|original| *original == deg), "no clone before a call");
        let open = cs.lookup_global_binding(&namespaces.resolve("open").unwrap())
            .and_then(|b| b.function_id)
            .expect("open is a function");
        assert!(cs.backward_solutions.contains_key(&open));
    }

    fn modules_built(lisp: &Tantalisp<'_>) -> u64 {
        let Backend::Jit { codegen, .. } = &lisp.backend else { panic!("JIT expected") };
        codegen.batch_counter
    }

    #[test]
    fn a_declaration_builds_no_llvm_module() {
        let mut lisp = new_bare();
        let before = modules_built(&lisp);
        assert_eq!(lisp.eval("(def f (fn [x] (+ x 1)))").unwrap(), "#<lambda>");
        assert_eq!(lisp.eval("(deftype P [x@Int y@Int])").unwrap(), "#<lambda>");
        assert_eq!(lisp.eval("(defsum Shape (Circle [r@Float]) (Rect [w@Float h@Float]))").unwrap(), "#<lambda>");
        assert_eq!(lisp.eval("(defprotocol Len (len [x]))").unwrap(), "nil");
        assert_eq!(lisp.eval("(extend-type String Len (len [s] 1))").unwrap(), "nil");
        assert_eq!(lisp.eval("(defmacro m [x] x)").unwrap(), "()");
        assert_eq!(lisp.eval("(in-ns other)").unwrap(), "nil");
        assert_eq!(lisp.eval("(in-ns user)").unwrap(), "nil");
        assert_eq!(modules_built(&lisp), before, "a declaration went through LLVM");

        assert_eq!(lisp.eval("(f 1)").unwrap(), "2");
        assert_eq!(lisp.eval("(.y (P 1 2))").unwrap(), "2");
        assert_eq!(lisp.eval("(len \"abc\")").unwrap(), "1");
        assert!(modules_built(&lisp) > before);
    }

    #[test]
    fn the_core_protocols_load_without_an_llvm_module() {
        assert_eq!(modules_built(&new_bare()), 0);
    }

    #[test]
    fn the_bind_step_leaves_one_reference_in_the_global_slot() {
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x] x))").unwrap();
        assert_eq!(lisp.global_refcount("f"), Some(1));
        lisp.eval("(deftype P [x@Int])").unwrap();
        assert_eq!(lisp.global_refcount("P"), Some(1));
        lisp.eval("(defsum Shape (Circle [r@Float]) (Rect [w@Float h@Float]))").unwrap();
        assert_eq!(lisp.global_refcount("Circle"), Some(1));
        assert_eq!(lisp.global_refcount("Rect"), Some(1));
        lisp.eval("(defprotocol Len (len [x]) (width [x y]))").unwrap();
        assert_eq!(lisp.global_refcount("len"), Some(1));
        assert_eq!(lisp.global_refcount("width"), Some(1));
    }

    #[test]
    fn redefining_a_declared_function_releases_the_old_closure() {
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x] 1))").unwrap();
        lisp.eval("(def kept f)").unwrap();
        assert_eq!(lisp.global_refcount("f"), Some(2), "f and kept hold the same closure");
        lisp.eval("(def f (fn [x] 2))").unwrap();
        assert_eq!(lisp.global_refcount("kept"), Some(1), "the redefinition released f's reference");
        assert_eq!(lisp.global_refcount("f"), Some(1));
        for _ in 0..20 {
            lisp.eval("(def f (fn [x] 3))").unwrap();
            assert_eq!(lisp.global_refcount("f"), Some(1));
        }
        assert_eq!(lisp.eval("(kept 0)").unwrap(), "1");
        assert_eq!(lisp.eval("(f 0)").unwrap(), "3");
    }

    fn macros_compiled(lisp: &Tantalisp<'_>) -> u64 {
        let Backend::Jit { codegen, .. } = &lisp.backend else { panic!("JIT expected") };
        codegen.macro_entries.len() as u64
    }

    #[test]
    fn a_prelude_load_builds_a_module_only_for_each_macro_it_uses() {
        let mut lisp = new_full_lisp();
        let (modules, macros) = (modules_built(&lisp), macros_compiled(&lisp));
        assert_eq!(modules, macros, "a prelude form went through LLVM");
        assert!(macros >= 1, "defn is used while the prelude loads");
        assert!(macros <= 35, "more macro functions than the prelude has macros");

        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
        assert_eq!(modules_built(&lisp), modules + 1);
    }

    #[test]
    fn a_macro_is_compiled_once_whatever_it_is_called_with() {
        let mut lisp = new_bare();
        lisp.eval("(defmacro show [x] `(quote ~x))").unwrap();
        let before = modules_built(&lisp);
        assert_eq!(macros_compiled(&lisp), 0, "nothing is compiled at defmacro");
        let calls = ["(show 1)", "(show sym)", "(show (a b))", "(show [1 2])", "(show \"s\")",
                     "(show :k)", "(show {:a 1})", "(show 1.5)", "(show 1)", "(show (c))"];
        for call in calls {
            lisp.eval(call).unwrap();
        }
        assert_eq!(macros_compiled(&lisp), 1);
        assert_eq!(modules_built(&lisp), before + 1 + calls.len() as u64,
            "one module for the macro and one for each form evaluated");
    }

    #[test]
    fn a_macro_call_releases_its_arguments() {
        let mut lisp = new_bare();
        lisp.eval("(defmacro stash [x] (do (def held x) nil))").unwrap();
        lisp.eval("(defmacro stash-rest [& xs] (do (def held-rest xs) nil))").unwrap();
        lisp.eval("(defmacro stash-first [a & xs] (do (def held-first (first xs)) (def held-a a) nil))").unwrap();
        for _ in 0..5 {
            lisp.eval("(stash (a [b {:k c}] \"s\"))").unwrap();
            assert_eq!(lisp.global_refcount("held"), Some(1), "the argument value is held by the global alone");
            lisp.eval("(stash-rest (p q) r 3)").unwrap();
            assert_eq!(lisp.global_refcount("held-rest"), Some(1), "the rest list is held by the global alone");
            lisp.eval("(stash-first (z) (p q) r)").unwrap();
            assert_eq!(lisp.global_refcount("held-first"), Some(1), "the rest list was released, its element lives on");
            assert_eq!(lisp.global_refcount("held-a"), Some(1));
        }
        assert_eq!(lisp.eval("held").unwrap(), "(a [b {:k c}] s)");
        assert_eq!(lisp.eval("held-rest").unwrap(), "((p q) r 3)");
        assert_eq!(lisp.eval("held-first").unwrap(), "(p q)");
    }

    #[test]
    fn a_macro_call_releases_its_result() {
        let mut lisp = new_bare();
        lisp.eval("(def form (list '+ 1 2))").unwrap();
        lisp.eval("(defmacro ret [] form)").unwrap();
        lisp.eval("(defmacro ret-arg [x] x)").unwrap();
        lisp.eval("(defmacro keep [x] (do (def kept x) x))").unwrap();
        for _ in 0..10 {
            assert_eq!(lisp.eval("(ret)").unwrap(), "3");
            assert_eq!(lisp.global_refcount("form"), Some(1), "the returned value was released after conversion");
            assert_eq!(lisp.eval("(ret-arg (+ 2 2))").unwrap(), "4");
            assert_eq!(lisp.eval("(keep (+ 3 3))").unwrap(), "6");
            assert_eq!(lisp.global_refcount("kept"), Some(1), "argument and result are one value, released twice");
        }
    }

    #[test]
    fn a_failing_macro_call_releases_its_arguments() {
        let mut lisp = new_bare();
        lisp.eval("(defmacro boom [x] (do (def seen x) (first 5)))").unwrap();
        for _ in 0..5 {
            let err = lisp.eval("(boom (a b))").expect_err("the body traps").to_string();
            assert!(err.contains("boom"), "the error names the macro: {err}");
            assert_eq!(lisp.global_refcount("seen"), Some(1));
        }
    }

    #[test]
    fn calling_a_non_function_is_a_runtime_trap_not_a_compile_error() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(let [x 5] (if (fn? x) (x) x))").unwrap(), "5");
        assert_eq!(lisp.eval("(let [x \"a\"] (if (fn? x) (x 1 2) x))").unwrap(), "a");
        assert_eq!(lisp.eval("(let [x (fn [] 7)] (if (fn? x) (x) x))").unwrap(), "7");

        lisp.eval("(def call (fn [f] (f)))").unwrap();
        assert_eq!(lisp.eval("(call (fn [] 7))").unwrap(), "7");
        for (form, ty) in [
            ("(let [x 5] (x))", "Int"), ("(5 1 2)", "Int"), ("(let [x 2.5] (x))", "Float"),
            ("(let [x true] (x))", "Bool"), ("(\"a\")", "String"), ("((list 1 2) 0)", "List"),
            ("([1 2] 0)", "Vector"), ("({:a 1} :a)", "Map"), ("(:a {:a 1})", "Keyword"),
            ("(call 5)", "Int"), ("(call 2.5)", "Float"), ("(call \"a\")", "String"), ("(call (list 1))", "List"),
            ("(+ 1 (let [x 5] (x)))", "Int"), ("(if (= 1 1) (let [x 5] (x)) 0)", "Int"),
        ] {
            let err = lisp.eval(form).unwrap_err().to_string();
            assert!(err.contains(&format!("cannot call a value of type {ty}")), "{form}: {err}");
        }
        assert_eq!(lisp.eval("(if (= 1 2) (let [x 5] (x)) 0)").unwrap(), "0");

        lisp.eval("(def flag 0)").unwrap();
        lisp.eval("(do (def flag 1) (let [x 5] (x)) (def flag 2))").unwrap_err();
        assert_eq!(lisp.eval("flag").unwrap(), "1");
        assert_eq!(lisp.eval("(call (fn [] 8))").unwrap(), "8");
    }

    #[test]
    fn test_improper_cons_compiles_and_prints_dotted() {
        // Found porting microKanren (2026-08-11). The runtime cons cell holds
        // a plain boxed LispVal as its tail and has ALWAYS accepted a non-list
        // one — `(cons a b)` worked whenever inference produced `Any`. The
        // codegen gate rejected it only when the type happened to be CONCRETE,
        // so an improper pair was reachable dynamically but unwritable as a
        // literal. Both halves are pinned here: it compiles, and it prints in
        // dotted notation instead of silently dropping the tail (which made
        // `(cons 1 2)` display as `(1)`, indistinguishable from a real list).
        assert_result("(cons 1 2)", "(1 . 2)");
        // A string or vector tail is a sequence, as in Clojure.
        assert_result("(cons 1 \"a\")", "(1 \\a)");
        assert_result("(cons 1 [2 3])", "(1 2 3)");
        assert_result("(cons 1 (cons 2 3))", "(1 2 . 3)");
        // Proper lists are unchanged.
        assert_result("(cons 1 nil)", "(1)");
        assert_result("(cons 1 (list 2))", "(1 2)");
        // `rest` of an improper pair yields the tail itself.
        assert_result("(rest (cons 1 2))", "2");
        assert_result("(first (cons 1 2))", "1");
    }

    #[test]
    fn test_improper_list_from_a_macro_is_a_clean_error() {
        // `SExpr` has no dotted-pair form, so macro output that is an improper
        // list cannot be represented as source. It used to be TRUNCATED
        // silently — the tail vanished and the macro expanded into subtly
        // wrong code. Now that `(cons a b)` compiles for any `b`, this is
        // reachable from ordinary macro output, so it must say so.
        let mut lisp = new_bare();
        lisp.eval("(defmacro bad [] (cons 1 2))").unwrap();
        let err = lisp.eval("(bad)").unwrap_err();
        assert!(err.to_string().contains("improper list"), "got: {err}");
    }

    // --- protocols: parametric (Phase P commit 5) ----------------------------

    const PSEQ_SETUP: [&str; 3] = [
        "(deftype Cnt [n@Int])",
        "(defprotocol (Seq2 T) (first2 [s] (? T)) (rest2 [s] (Seq2 T)))",
        "(extend-type Cnt (Seq2 Int) (first2 [c] (.n c)) (rest2 [c] (Cnt (- (.n c) 1))))",
    ];

    #[test]
    fn test_parametric_protocol_static_dispatch_end_to_end() {
        let mut lisp = new_bare();
        for form in PSEQ_SETUP { lisp.eval(form).unwrap(); }
        assert_eq!(lisp.eval("(first2 (Cnt 5))").unwrap(), "5");
        // The §4.2 property through a parametric protocol: the caller sees
        // the impl's INFERRED Int return (not the declared `(? T)` contract),
        // so native arithmetic on the result compiles.
        assert_eq!(lisp.eval("(+ (first2 (Cnt 5)) 1)").unwrap(), "6");
        // Chained through rest2's declared (Seq2 T) contract — inference sees
        // the impl's Cnt return and re-dispatches statically.
        assert_eq!(lisp.eval("(first2 (rest2 (Cnt 5)))").unwrap(), "4");
    }

    #[test]
    fn test_parametric_protocol_dynamic_dispatch_through_hof() {
        // The method-as-value stub: per-element dynamic dispatch, with the
        // declared (? T) return sanitized at the dynamic boundary.
        let mut lisp = new_lisp();
        for form in PSEQ_SETUP { lisp.eval(form).unwrap(); }
        assert_eq!(lisp.eval("(map first2 (list (Cnt 1) (Cnt 2)))").unwrap(), "(1 2)");
    }

    // --- protocols: dynamic dispatch (Phase P commit 4) ----------------------

    #[test]
    fn test_protocol_method_as_a_value_through_hofs() {
        // The fallback stub bound as the method's global value: (map area xs)
        // dispatches per element across DIFFERENT receiver types at runtime.
        let mut lisp = new_lisp();
        for form in PROTO_SETUP { lisp.eval(form).unwrap(); }
        assert_eq!(lisp.eval("(map area (list (Point 3 4) (Circ 2)))").unwrap(), "(12 12)");
    }

    #[test]
    fn test_protocol_dynamic_dispatch_through_any_param() {
        let mut lisp = new_bare();
        for form in PROTO_SETUP { lisp.eval(form).unwrap(); }
        lisp.eval("(def dyn (fn [x] (area x)))").unwrap();
        assert_eq!(lisp.eval("(dyn (Point 2 3))").unwrap(), "6");
        assert_eq!(lisp.eval("(dyn (Circ 1))").unwrap(), "3");

        // A runtime miss is a graceful error naming the method...
        let err = lisp.eval("(dyn 7)").unwrap_err().to_string();
        assert!(err.contains("no method"), "got: {err}");
        // ...and the session survives.
        assert_eq!(lisp.eval("(dyn (Point 1 1))").unwrap(), "1");
    }

    #[test]
    fn test_extend_type_invalidates_the_dispatch_cache() {
        // A key that FAILED to resolve must succeed after a later extend-type
        // registers an impl for it (per-line cache invalidation, §9.3).
        let mut lisp = new_bare();
        for form in PROTO_SETUP { lisp.eval(form).unwrap(); }
        lisp.eval("(def dyn (fn [x] (area x)))").unwrap();
        assert!(lisp.eval("(dyn 7)").is_err(), "Int has no impl yet");

        lisp.eval("(extend-type Int Area (area [n] (* n n)))").unwrap();
        assert_eq!(lisp.eval("(dyn 7)").unwrap(), "49",
            "the negative cache entry must not outlive the extend-type");
    }

    // ========================================================================
    // Phase O: operators open up (§10)
    // ========================================================================
    // core.tlsp declares `Arith` (+ - * /) and `Ord` (< > <= >=), which ADOPTS
    // those operator entries — every call site reroutes from PrimOp to
    // MethodCall. The whole phase rests on that costing nothing until someone
    // actually registers an impl.

    #[test]
    fn test_arith_adoption_leaves_the_builtins_untouched() {
        let mut lisp = new_lisp();
        // Concrete, mixed, n-ary, unrefined-then-called, and as a value.
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
        assert_eq!(lisp.eval("(+ 1 2.5)").unwrap(), "3.5");
        assert_eq!(lisp.eval("(* 2.0 3)").unwrap(), "6.0");
        assert_eq!(lisp.eval("(- 10 3)").unwrap(), "7");
        assert_eq!(lisp.eval("(/ 7 2)").unwrap(), "3");
        assert_eq!(lisp.eval("(< 1 2.5)").unwrap(), "true");
        assert_eq!(lisp.eval("(>= 3 3)").unwrap(), "true");
        assert_eq!(lisp.eval("(reduce + 0 (list 1 2 3))").unwrap(), "6");
        assert_eq!(lisp.eval("(reduce + 0.0 (list 1.5 2.5))").unwrap(), "4.0");
    }

    #[test]
    fn test_an_adopted_operator_still_lowers_to_its_primop() {
        // The headline claim, checked on the IR rather than the answer: after
        // adoption `+` is a protocol method, and `(+ 1 2)` must STILL be one
        // Add PrimOp — not a MethodCall, not a call into the dispatcher.
        use crate::ir::instructions::Instruction;
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(def g (fn [a@Int b@Int] (+ a b)))").unwrap(), "#<lambda>");
        assert_eq!(lisp.eval("(g 20 22)").unwrap(), "42");

        let (plus_id, entry) = lisp.namespaces.resolve_method("core", "+").expect("+ must resolve");
        assert!(entry.operator().is_none(), "precondition: Arith adopted the entry");
        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };

        // `g`'s own body, not the whole program: core.tlsp and the prelude are
        // full of MethodCalls to the collection protocols, which SHOULD be
        // dynamic, and `+`'s dispatch stub is a MethodCall by construction.
        // HIGHEST id among the (Int, Int) candidates, not the first one found:
        // the prelude defines several two-Int-param helpers of its own
        // (range-from, min-key, msort …), and `cs.functions` is a HashMap, so
        // `find` picked an arbitrary one once the library grew. Ids are handed
        // out in compilation order and `g` is compiled last, so the newest
        // match is `g`'s specialization.
        let g = cs.functions.values()
            .filter(|f| f.params.len() == 2 && f.params.iter().all(|p| *p.ty() == Type::Int))
            .max_by_key(|f| f.id.0)
            .expect("the (Int, Int) specialization of g must exist");
        let ops: Vec<&Instruction> = g.blocks.iter().flat_map(|bb| bb.instructions.iter()).collect();

        assert!(ops.iter().any(|i| matches!(i,
            Instruction::PrimOp { op: crate::ir::ir_types::Operator::Add, .. })),
            "the adopted operator must still emit its PrimOp");
        assert!(!ops.iter().any(|i| matches!(i,
            Instruction::MethodCall { method, .. } if *method == plus_id)),
            "no MethodCall to `+` may survive in a body the user never extended");
    }

    /// The one deftype the phase exists for. Both operands dispatch, so the
    /// impl registers `[Complex, Complex]`.
    const COMPLEX_SETUP: &[&str] = &[
        "(deftype Complex [re@Float im@Float])",
        r#"(extend-type Complex
              Show  (show [c] (str "(" (.re c) "+" (.im c) "i)"))
              Arith (+ [a b] (Complex. (+ (.re a) (.re b)) (+ (.im a) (.im b))))
                    (* [a b] (Complex. (- (* (.re a) (.re b)) (* (.im a) (.im b)))
                                       (+ (* (.re a) (.im b)) (* (.im a) (.re b))))))"#,
    ];

    #[test]
    fn test_a_user_type_registers_arithmetic() {
        let mut lisp = new_lisp();
        for form in COMPLEX_SETUP { lisp.eval(form).unwrap(); }
        lisp.eval("(def c1 (Complex. 1.0 2.0))").unwrap();
        lisp.eval("(def c2 (Complex. 3.0 4.0))").unwrap();

        assert_eq!(lisp.eval("(+ c1 c2)").unwrap(), "(4.0+6.0i)");
        assert_eq!(lisp.eval("(* c1 c2)").unwrap(), "(-5.0+10.0i)");
        // As a VALUE, through a HOF — the entry is no longer intrinsic-only,
        // so `+` resolves to the dispatch stub instead of the eta wrapper.
        assert_eq!(lisp.eval("(reduce + (Complex. 0.0 0.0) (list c1 c2))").unwrap(), "(4.0+6.0i)");
        // Membership, and the un-registered operator's honest error.
        assert_eq!(lisp.eval("(satisfies? Arith c1)").unwrap(), "true");
        // A method of Arith the type did NOT implement misses by name rather
        // than crashing inside the operator's codegen — the reason the
        // build-time shortcut asks about the argument types (`shortcut_for`)
        // instead of firing for every intrinsic-only entry.
        let e = lisp.eval("(- c1 c2)").unwrap_err().to_string();
        assert!(e.contains("no method"), "an unregistered Arith method must miss cleanly, got: {e}");
    }

    #[test]
    fn test_registering_a_user_impl_does_not_break_builtin_arithmetic() {
        // The regression the phase is most likely to cause: a registered impl
        // ends the intrinsic shortcut, and from then on every builtin `+` has
        // to survive real dispatch. Mixed numerics are the sharp case — they
        // match NO row (coercion's job, not dispatch's), so a resolve-only
        // consumer answers "no method '+' for (Int, Float)".
        let mut lisp = new_lisp();
        for form in COMPLEX_SETUP { lisp.eval(form).unwrap(); }

        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
        assert_eq!(lisp.eval("(+ 1 2.5)").unwrap(), "3.5");
        assert_eq!(lisp.eval("(* 2 1.5)").unwrap(), "3.0");
        assert_eq!(lisp.eval("(reduce + 0 (list 1 2 3))").unwrap(), "6");
        assert_eq!(lisp.eval("(sum [1 2 3 4])").unwrap(), "10");
        assert_eq!(lisp.eval("(def h (fn [x] (+ x 1)))").unwrap(), "#<lambda>");
        assert_eq!(lisp.eval("(h 41)").unwrap(), "42");
    }

    #[test]
    fn test_a_competing_impl_widens_the_declared_arithmetic_signature() {
        // Site 2 of the funnel: backward inference narrows an uncalled
        // function's params against the DECLARED sig
        // (`ConstraintSolver::required_arg_types` reads `entry.sig.params`).
        // For the operator core that sig is a SUMMARY of what is registered,
        // not a contract — so registering `+` for a record has to widen it, or
        // the compiler keeps telling itself `x` is numeric in
        // `(fn [x] (+ x 1))` for a `+` that is no longer numeric-only.
        let mut lisp = new_lisp();
        let before = lisp.namespaces.resolve_method("core", "+")
            .expect("+ must resolve").1.sig.params.clone();
        assert_eq!(before, vec![Type::Numeric, Type::Numeric],
            "core.tlsp declares the sig arithmetic has always had implicitly");

        for form in COMPLEX_SETUP { lisp.eval(form).unwrap(); }
        let after = &lisp.namespaces.resolve_method("core", "+")
            .expect("+ must resolve").1.sig.params;
        assert!(after.iter().all(|t| !t.is_subtype_of(&Type::Numeric)),
            "a Complex row must widen every dispatch position past Numeric, got {after:?}");
        // …and the generic function still works when it IS called with an Int.
        lisp.eval("(def f (fn [x] (+ x 1)))").unwrap();
        assert_eq!(lisp.eval("(f 41)").unwrap(), "42");
    }

    #[test]
    fn test_arith_declaration_widening_does_not_touch_protocol_contracts() {
        // The other half of the rule: a protocol's declared sig is a promise
        // to callers. `(first [s] (? T))` must not drift because an impl
        // arrived — only the operator core's summary moves.
        let mut lisp = new_lisp();
        let before = lisp.namespaces.resolve_method("core", "first")
            .expect("first must resolve").1.sig.clone();
        lisp.eval("(deftype Two [a@Int b@Int])").unwrap();
        lisp.eval("(extend-type Two (Seq Int) (first [t] (.a t)) (rest [t] nil))").unwrap();
        assert_eq!(lisp.eval("(first (Two. 7 8))").unwrap(), "7");

        let after = &lisp.namespaces.resolve_method("core", "first").expect("first must resolve").1.sig;
        assert_eq!(&before, after, "a protocol's declared signature is a contract, not a summary");
    }

    // --- c3: Eq, the total operator -------------------------------------
    // `=` cannot be adopted the way the collection ops were. Its builtin row
    // is the catch-all [Any, Any], which `resolve` matches even on ABSTRACT
    // arguments — so leaving it in `impls` resolves every `=` statically to
    // the builtin and a user impl is never reached from generic code. And the
    // per-receiver rebuild is unavailable: equality dispatches on both
    // operands and must answer `false` for every cross-type pair. The builtin
    // moves to `default_intrinsic`, invisible to dispatch.

    const MONEY_SETUP: &[&str] = &[
        "(deftype Money [cents@Int cur@String])",
        r#"(extend-type Money
              Show (show [m] (str (.cents m) (.cur m)))
              Eq   (= [a b] (= (.cents a) (.cents b))))"#,
    ];

    #[test]
    fn test_eq_adoption_leaves_the_builtin_equality_untouched() {
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(= 1 1)").unwrap(), "true");
        assert_eq!(lisp.eval("(= 1 2)").unwrap(), "false");
        assert_eq!(lisp.eval(r#"(= "a" "a")"#).unwrap(), "true");
        assert_eq!(lisp.eval("(= :k :k)").unwrap(), "true");
        assert_eq!(lisp.eval(r#"(= 1 "a")"#).unwrap(), "false", "cross-type equality is false, not a miss");
        assert_eq!(lisp.eval("(= (list 1 2) (list 1 2))").unwrap(), "true");
        assert_eq!(lisp.eval("(!= 1 2)").unwrap(), "true");
    }

    #[test]
    fn test_the_builtin_equality_row_left_dispatch() {
        // Structural: the catch-all must NOT be a row. A row would match
        // [Any, Any] and statically resolve every generic `=` to the builtin.
        let lisp = new_lisp();
        let (_, entry) = lisp.namespaces.resolve_method("core", "=").expect("= must resolve");
        assert!(entry.impls.is_empty(), "no dispatch row may exist for a total operator");
        assert_eq!(entry.default_intrinsic, Some(crate::ir::ir_types::Operator::Eq),
            "the builtin belongs in the last-resort slot");
        assert!(matches!(entry.resolve(&[Type::Any, Type::Any]),
            crate::ir::method_table::Resolution::Unresolved),
            "abstract operands must stay unresolved so the call goes dynamic");
    }

    #[test]
    fn test_a_user_type_registers_equality() {
        let mut lisp = new_lisp();
        for form in MONEY_SETUP { lisp.eval(form).unwrap(); }
        lisp.eval(r#"(def m1 (Money. 100 "USD"))"#).unwrap();
        lisp.eval(r#"(def m2 (Money. 100 "EUR"))"#).unwrap();

        // The impl compares cents only, so it is distinguishable from both
        // pointer identity and structural equality.
        assert_eq!(lisp.eval("(= m1 m2)").unwrap(), "true", "the user impl decides");
        assert_eq!(lisp.eval(r#"(= m1 (Money. 7 "USD"))"#).unwrap(), "false");
        assert_eq!(lisp.eval("(satisfies? Eq m1)").unwrap(), "true");
        // Builtin equality survives the registration.
        assert_eq!(lisp.eval("(= 1 1)").unwrap(), "true");
        assert_eq!(lisp.eval(r#"(= "a" "b")"#).unwrap(), "false");
    }

    #[test]
    fn test_a_user_equality_is_reached_from_generic_code() {
        // THE reason for the last-resort slot. With the builtin as a
        // catch-all row, both of these resolve statically to `runtime_equals`
        // and the impl above may as well not exist.
        let mut lisp = new_lisp();
        for form in MONEY_SETUP { lisp.eval(form).unwrap(); }
        lisp.eval(r#"(def m1 (Money. 100 "USD"))"#).unwrap();
        lisp.eval(r#"(def m2 (Money. 100 "EUR"))"#).unwrap();

        // Unrefined params — dispatch cannot be decided until runtime.
        lisp.eval("(def eq2 (fn [a b] (= a b)))").unwrap();
        assert_eq!(lisp.eval("(eq2 m1 m2)").unwrap(), "true", "user impl through a generic fn");
        assert_eq!(lisp.eval("(eq2 1 2)").unwrap(), "false", "builtin through the same fn");
        assert_eq!(lisp.eval(r#"(eq2 "a" "a")"#).unwrap(), "true");

        // And fully tag-erased, through a HOF.
        assert_eq!(
            lisp.eval(r#"(filter (fn [x] (= x m1)) (list m2 (Money. 7 "USD")))"#).unwrap(),
            "(100EUR)");
    }

    #[test]
    fn test_arithmetic_baked_in_before_the_impl_dispatches_on_records() {
        // Originals keep their PrimOps on purpose: backward inference reads
        // them to constrain uncalled params (site 2), so `+` cannot simply
        // lower to a MethodCall everywhere. A function compiled BEFORE an
        // `extend-type … Arith` therefore has `Add` baked into the IR every
        // later specialization is cloned from — and this used to pin that
        // as a hard failure on record operands.
        //
        // The applicator's §5e now sends an arithmetic PrimOp whose operands
        // inference could not type as numbers back to the method table as a
        // runtime-dispatched MethodCall, and the record clone reaches the
        // impl registered after it was written. A clone with concrete
        // numeric operands keeps its PrimOp, so `fib` pays nothing — the
        // route the two reverted `bake_for` attempts could not take.
        let mut lisp = new_lisp();
        lisp.eval("(def add2 (fn [a b] (+ a b)))").unwrap();
        assert_eq!(lisp.eval("(add2 1 2)").unwrap(), "3");

        for form in COMPLEX_SETUP { lisp.eval(form).unwrap(); }
        assert_eq!(lisp.eval("(+ (Complex. 1.0 2.0) (Complex. 3.0 4.0))").unwrap(), "(4.0+6.0i)");
        assert_eq!(lisp.eval("(add2 (Complex. 1.0 2.0) (Complex. 3.0 4.0))").unwrap(), "(4.0+6.0i)");
        assert_eq!(lisp.eval("(add2 1 2.5)").unwrap(), "3.5");
    }

    /// `(+ a b)` on two values inference only knows as `Any` dispatches on
    /// their runtime tags instead of assuming Int: the §5e Int fallback used
    /// to trap the moment one of them held a Float.
    #[test]
    fn a_long_chain_of_conditional_bindings_converges() {
        let mut lisp = new_bare();
        let binds: Vec<String> = (1..=14)
            .map(|i| format!("a{i} (if c (+ a{} 1) a{})", i - 1, i - 1))
            .collect();
        lisp.eval(&format!("(def f (fn [c] (let [a0 0 {}] a14)))", binds.join(" "))).unwrap();
        assert_eq!(lisp.eval("(f true)").unwrap(), "14");
        assert_eq!(lisp.eval("(f false)").unwrap(), "0");
    }

    #[test]
    fn arithmetic_on_any_operands_dispatches_at_runtime() {
        let mut lisp = new_bare();
        lisp.eval("(def step (fn [a] (+ a 1)))").unwrap();
        lisp.eval("(def gen-loop (fn [f n a] (if (<= n 0) a (gen-loop f (- n 1) (f a)))))").unwrap();
        assert_eq!(lisp.eval("(+ (gen-loop step 20 0) (gen-loop step 20 0.0))").unwrap(), "40.0");
    }

    #[test]
    fn comparison_on_any_operands_dispatches_at_runtime() {
        let mut lisp = new_bare();
        lisp.eval("(def lt (fn [k] ((fn [] (< (k 1.0) (k 2.0))))))").unwrap();
        assert_eq!(lisp.eval("(lt (fn [x] x))").unwrap(), "true");
        assert_eq!(lisp.eval("(lt (fn [x] (- 0.0 x)))").unwrap(), "false");
        assert_eq!(lisp.eval("(if (lt (fn [x] x)) 1 2)").unwrap(), "1");
    }

    #[test]
    fn test_an_explicit_annotation_registers_a_mixed_arithmetic_row() {
        // Homogeneous-by-default is a DEFAULT, not a rule: annotating a
        // non-receiver param writes that position into the dispatch tuple, so
        // `Complex + Int` is its own registration.
        let mut lisp = new_lisp();
        for form in COMPLEX_SETUP { lisp.eval(form).unwrap(); }
        lisp.eval("(extend-type Complex Arith (+ [a b@Int] (Complex. (+ (.re a) b) (.im a))))").unwrap();
        lisp.eval("(def c (Complex. 1.0 2.0))").unwrap();

        assert_eq!(lisp.eval("(+ c 10)").unwrap(), "(11.0+2.0i)", "the mixed row");
        assert_eq!(lisp.eval("(+ c c)").unwrap(), "(2.0+4.0i)", "the homogeneous row still stands");
        assert_eq!(lisp.eval("(+ 1 2.5)").unwrap(), "3.5", "and the builtins are still there");
    }

    // =======================================================================
    // Characterization tests for KNOWN FOOTGUNS
    // =======================================================================
    //
    // These pin CURRENT behaviour, not desired behaviour. They exist because
    // of the principle in `proposals/optional-types-open-problem.md` §0: a
    // performance or soundness cliff recorded only in a source comment is a
    // trap the next reader inherits without being told. A test is the cheapest
    // way to make one visible.
    //
    // **If one of these fails, that is probably GOOD NEWS.** The right
    // response is to check whether the footgun was fixed, and if so delete the
    // test and update the doc — not to restore the old behaviour.

    /// FOOTGUN: `nth` declares a TOTAL result type it cannot honour.
    ///
    /// `runtime_poly_nth` returns nil for an out-of-range index, but
    /// `Operator::Nth`'s `result_type` projects the bare element type — a
    /// deliberate, measured trade (see the `Nth` arm) to avoid the
    /// specialization cliff that `(? T)` triggers. `get` carries the honest
    /// `(? V)` because it is not on a hot indexing path.
    ///
    /// The cost of the lie, pinned here: inside a typed function an
    /// out-of-range `nth` yields a WRONG VALUE (nil read as the integer 0)
    /// and defers a type-assertion error to whatever form runs next.
    #[test]
    fn nth_honours_its_declared_type_by_trapping() {
        // WAS `nth_declares_a_total_type_it_cannot_honour`, and it recorded a
        // real footgun: `nth` declared the element type and returned nil out
        // of range, so inside a concretely-typed function the nil tripped the
        // checked unbox that the (wrongly) concrete type licensed. The user
        // never wrote a type assertion; `nth`'s declared type wrote one for
        // them, and under `--file` the form even printed `0` — nil's payload
        // read as an Int — before surfacing an error on the NEXT form.
        //
        // Phase 3b (partial-operations-and-optional-types §3.1) closes it the
        // way the divergence dimension always could: keep the narrow type and
        // TRAP. Same declared type, no longer a lie.
        let mut lisp = new_bare();
        assert!(lisp.eval("(nth [1 2] 5)").unwrap_err().to_string()
            .contains("nth: index 5 out of range"));

        // The shape that used to lie now blames the right operation, at the
        // right place, whether or not the dest was inferred concrete.
        lisp.eval("(def g (fn [v@[Int] i@Int] (nth v i)))").unwrap();
        let err = lisp.eval("(g [1 2] 5)").unwrap_err().to_string();
        assert!(err.contains("nth: index 5 out of range"),
            "the error must name the out-of-range index, not a type assertion: {err}");
        assert!(!err.contains("type assertion failed"), "{err}");

        // And the in-range answer is unchanged — the point is that the type
        // was always right, only the miss was wrong.
        assert_eq!(lisp.eval("(g [1 2] 0)").unwrap(), "1");
    }

    /// A self-recursive function whose self-call is in tail position is a
    /// loop: no call, a back-edge. The rewrite happens in the builder,
    /// before inference, so it cannot depend on the return type being
    /// concrete — the four shapes below used to be a cliff keyed on exactly
    /// that, and now compile to the same loop.
    #[test]
    fn a_concrete_return_type_keeps_the_self_call_a_loop() {
        assert!(self_recursion_is_a_loop("(def walk (fn [s@String i@Int acc@Int] \
                                            (if (< i 3) (walk s (+ i 1) (+ acc 1)) acc)))",
                                         "(walk \"abc\" 0 0)"));
    }

    /// The cliff this test used to pin: a `(? Char)` flowing into the
    /// accumulator made the self-call a global load plus
    /// `runtime_specialize_and_call`, once per iteration — 127 ms/1M on the
    /// equivalent `nth` loop, then a stack overflow. For TAIL self-recursion
    /// there is no longer a self-call to demote: the accumulator's phi joins
    /// the union and stays boxed, which is the honest cost of the union, and
    /// the loop is a loop. (A non-tail self-call with a widened argument
    /// still takes the dynamic path — see
    /// `test_self_recursive_call_with_widened_arg_stays_dynamic`.)
    ///
    /// See `proposals/partial-operations-and-optional-types.md` §5.
    #[test]
    fn a_nilable_accumulator_no_longer_demotes_a_tail_self_call() {
        assert!(self_recursion_is_a_loop("(def walkn (fn [s@String i@Int acc] \
                                            (if (< i 3) (walkn s (+ i 1) (char-at s i nil)) acc)))",
                                         "(walkn \"abc\" 0 nil)"));
    }

    /// The bare (trapping) arity declares Char; same loop either way now.
    #[test]
    fn the_trapping_arity_keeps_the_self_call_a_loop() {
        assert!(self_recursion_is_a_loop("(def walkt (fn [s@String i@Int acc] \
                                            (if (< i 3) (walkt s (+ i 1) (char-at s i)) acc)))",
                                         "(walkt \"abc\" 0 nil)"));
    }

    /// core.tlsp's own shape: `strseq-count` steps a string this way on the
    /// hot path, discharging a `(? Char)` with an `if` before recurring.
    #[test]
    fn consuming_a_nilable_locally_is_still_a_loop() {
        assert!(self_recursion_is_a_loop("(def cnt (fn [s@String i@Int acc@Int] \
                                            (let [c (char-at s i nil)] \
                                              (if c (cnt s (+ i 1) (+ acc 1)) acc))))",
                                         "(cnt \"abc\" 0 0)"));
    }

    /// `fib`/`fact`-shaped recursion is not in tail position and stays a call.
    #[test]
    fn a_non_tail_self_call_stays_a_call() {
        assert!(!self_recursion_is_a_loop("(def fact (fn [n@Int] (if (<= n 1) 1 (* n (fact (- n 1))))))",
                                          "(fact 10)"));
        assert_result("(def fact (fn [n@Int] (if (<= n 1) 1 (* n (fact (- n 1)))))) (fact 10)", "3628800");
    }

    /// The Tetris crash (2026-09-23): a self-recursive loop threading a
    /// RECORD overflowed the stack between 100k and 200k iterations, because
    /// the caller released the record argument AFTER the self-call and that
    /// release kept `tailcallelim` from firing. Int-threading loops never
    /// had the problem — nothing to release. As a loop, the previous
    /// iteration's record is released at its last use, before the jump.
    #[test]
    fn a_self_recursive_loop_threading_a_record_does_not_grow_the_stack() {
        let mut lisp = new_bare();
        lisp.eval("(deftype P [x@Int])").unwrap();
        lisp.eval("(def spin (fn [p@P n@Int] (if (> n 0) (spin (P. (+ (.x p) 1)) (- n 1)) (.x p))))").unwrap();
        assert_eq!(lisp.eval("(spin (P. 0) 200000)").unwrap(), "200000");
    }

    /// The `filter-helper` shape: the loop header itself holds a trapping
    /// instruction (here `(.x p)`, a checked record read), which splits its
    /// LLVM block. The back-edge must land on the header's ENTRY — its phis
    /// — not on the post-split tail codegen re-registers for the benefit of
    /// successor phis ("PHINode should have one entry for each predecessor").
    #[test]
    fn a_loop_header_holding_a_trapping_instruction_is_entered_at_its_head() {
        let mut lisp = new_bare();
        lisp.eval("(deftype P [x@Int])").unwrap();
        lisp.eval("(def f (fn [p@P n@Int] (if (< n (.x p)) (f p (+ n 1)) n)))").unwrap();
        assert_eq!(lisp.eval("(f (P. 5) 0)").unwrap(), "5");
    }

    /// A loop variable passed through unchanged lists its own phi as an
    /// input. Joining in the phi's own seed — `Any` for an unannotated param
    /// — pinned it at `Any`, turning every `(pred x)` in a HOF helper into a
    /// fully dynamic call; the self-input must contribute nothing.
    #[test]
    fn a_pass_through_loop_variable_keeps_its_function_type() {
        use crate::ir::instructions::Instruction;
        let mut lisp = new_bare();
        lisp.eval("(def app (fn [f n acc] (if (> n 0) (app f (- n 1) (f acc)) acc)))").unwrap();
        lisp.eval("(app (fn [x] (+ x 1)) 3 0)").unwrap();
        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
        // `app`'s specialization: the only three-param function here (the
        // inline step lambda, defined later, has one).
        let f = cs.functions.values().filter(|f| f.params.len() == 3)
            .max_by_key(|f| f.id.0).unwrap();
        let fn_typed_phi = f.blocks.iter().flat_map(|bb| bb.instructions.iter()).any(|i| matches!(i,
            Instruction::Phi { dest, .. } if matches!(dest.ty.ty, Type::Function { .. })));
        assert!(fn_typed_phi, "the `f` loop variable must keep its function type:\n{f}");
    }

    // --- loop / recur ---------------------------------------------------------

    #[test]
    fn loop_and_recur_iterate_without_a_call() {
        assert_result("(loop [i 0 acc 0] (if (< i 10) (recur (+ i 1) (+ acc i)) acc))", "45");
        assert_result("(def f (fn [n] (loop [i 0 acc (list)] (if (< i n) (recur (+ i 1) (cons i acc)) acc)))) (f 3)",
                      "(2 1 0)");
        assert!(self_recursion_is_a_loop("(def f (fn [i acc] (if (< i 5) (recur (+ i 1) (+ acc i)) acc)))",
                                         "(f 0 0)"),
            "recur in a fn body targets the fn's own params");
        assert_result("(def f (fn [i acc] (if (< i 5) (recur (+ i 1) (+ acc i)) acc))) (f 0 0)", "10");
    }

    /// Every argument is evaluated before any variable is rebound.
    #[test]
    fn recur_rebinds_all_variables_at_once() {
        assert_result("(loop [a 1 b 2 n 0] (if (< n 1) (recur b a (+ n 1)) (list a b)))", "(2 1)");
    }

    #[test]
    fn recur_arity_and_position_are_checked() {
        let mut lisp = new_bare();
        let err = lisp.eval("(loop [i 0] (if (< i 1) (recur 1 2) i))").unwrap_err().to_string();
        assert!(err.contains("recur: expected 1 argument(s), got 2"), "{err}");
        let err = lisp.eval("(loop [i 0] (+ 1 (recur (+ i 1))))").unwrap_err().to_string();
        assert!(err.contains("recur: only allowed in tail position"), "{err}");
        let err = lisp.eval("(loop [i 0] (recur (+ i 1)))").unwrap_err().to_string();
        assert!(err.contains("loop: every tail position recurs"), "{err}");
        let err = lisp.eval("(recur 1)").unwrap_err().to_string();
        assert!(err.contains("recur: not inside a loop or fn body"), "{err}");
        let err = lisp.eval("(def f (fn [x] (recur x)))").unwrap_err().to_string();
        assert!(err.contains("never returns"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3", "a loop error must not brick the session");
    }

    /// An annotated variable asserts each `recur` argument, as a `let`
    /// binding asserts its value — the loop's contract stays a contract.
    #[test]
    fn an_annotated_loop_variable_checks_each_recur() {
        let mut lisp = new_bare();
        let err = lisp.eval("(loop [i@Int 0] (if (< i 3) (recur \"x\") i))").unwrap_err().to_string();
        assert!(err.contains("String") && err.contains("Int"), "{err}");
        assert_eq!(lisp.eval("(loop [i@Int 0] (if (< i 3) (recur (+ i 1)) i))").unwrap(), "3");
    }

    /// The rewrite is lexical: a `let` that rebinds the fn's name shadows it.
    #[test]
    fn a_self_call_shadowed_by_a_let_is_an_ordinary_call() {
        assert_result("(def f (fn [x] (let [f (fn [y] (* y 10))] (if (> x 0) (f x) 0)))) (f 3)", "30");
    }

    // --- refcounts around loops and branches ----------------------------------

    /// Releases go where a value DIES, not only after its last use: an owned
    /// value the taken branch never reads is released at that branch's head.
    /// Before liveness, `(if c (count k) 1)` leaked `k` on every false path —
    /// ~46 bytes per call, measured on a 2M-call loop.
    #[test]
    fn a_value_unused_on_one_branch_is_released_on_that_branch() {
        let mut lisp = new_bare();
        lisp.eval("(def xs (list 1 2))").unwrap();
        let xs0 = lisp.global_refcount("xs").unwrap();
        lisp.eval("(def g (fn [c] (let [k xs] (if c (count k) 1))))").unwrap();
        for form in ["(g false)", "(g false)", "(g true)", "(g false)"] {
            lisp.eval(form).unwrap();
            assert_eq!(lisp.global_refcount("xs").unwrap(), xs0, "{form} moved xs's refcount");
        }
    }

    #[test]
    fn a_type_predicate_on_a_concrete_type_prunes_the_dead_arm() {
        let mut lisp = new_bare();
        lisp.eval("(def force (fn [s] (if (fn? s) (s) s)))").unwrap();
        for (form, want) in [
            ("(force 5)", "5"), ("(force (fn [] 7))", "7"), ("(force \"abc\")", "abc"), ("(force 2.5)", "2.5"),
            ("(force (list 1 2))", "(1 2)"), ("(force [1 2])", "[1 2]"), ("(force nil)", "nil"),
            ("(force (first (list 5 \"a\")))", "5"), ("(force (first (list (fn [] 9) 1)))", "9"),
        ] {
            assert_eq!(lisp.eval(form).unwrap(), want, "{form}");
        }
        assert_eq!(itype(&mut lisp, "(force 5)"), "Int^Native");

        lisp.eval("(def trampoline (fn [f] (let [r (f)] (if (fn? r) (trampoline r) r))))").unwrap();
        assert_eq!(lisp.eval("(trampoline (fn [] (fn [] (fn [] 42))))").unwrap(), "42");

        lisp.eval("(def keys-or-str (fn [x] (if (map? x) (count (keys x)) (str x))))").unwrap();
        assert_eq!(lisp.eval("(keys-or-str 5)").unwrap(), "5");
        assert_eq!(lisp.eval("(keys-or-str {:a 1})").unwrap(), "1");

        lisp.eval("(def tag (fn [x] (if (string? x) x 0)))").unwrap();
        assert_eq!(itype(&mut lisp, "(tag 5)"), "Int^Native");
        assert_eq!(lisp.eval("(tag \"s\")").unwrap(), "s");
    }

    #[test]
    fn a_proved_bool_decides_a_branch_through_bindings_combinators_and_calls() {
        let mut lisp = Tantalisp::new_with_prelude_subset(
            DEBUG_MODE, false, false, &["defn", "and", "or", "when", "cond", "if-not"]).unwrap();
        lisp.eval("(def callable? (fn [x] (fn? x)))").unwrap();
        for (name, body, on_int) in [
            ("f-and", "(if (and (fn? s) (= 1 1)) (s) s)", "5"),
            ("f-or", "(if (or (int? s) (fn? s)) (if (fn? s) (s) (+ s 1)) s)", "6"),
            ("f-let", "(let [p (fn? s) q p] (if q (s) s))", "5"),
            ("f-when", "(if (when (fn? s) true) (s) s)", "5"),
            ("f-wrap", "(if (callable? s) (s) s)", "5"),
            ("f-if-not", "(if-not (fn? s) s (s))", "5"),
            ("f-cond", "(cond (int? s) (+ s 1) (fn? s) (s) :else s)", "6"),
            ("f-nested", "(if (if (fn? s) true false) (s) s)", "5"),
        ] {
            lisp.eval(&format!("(def {name} (fn [s] {body}))")).unwrap();
            for (arg, want) in [("5", on_int), ("(fn [] 7)", "7"), ("\"a\"", "a"), ("(first (list 5 \"a\"))", on_int)] {
                let form = format!("({name} {arg})");
                let got = lisp.eval(&form).unwrap_or_else(|e| panic!("{form}: {e}"));
                assert_eq!(got, want, "{form}");
            }
        }
        assert_eq!(itype(&mut lisp, "(f-wrap 5)"), "Int^Native");
        assert_eq!(itype(&mut lisp, "(callable? 5)"), "Bool^Native");
    }

    #[test]
    fn a_proved_bool_is_forgotten_wherever_it_is_stored() {
        let mut lisp = new_bare();
        assert_eq!(itype(&mut lisp, "(list (int? 5))"), "List<Bool>^Boxed");
        assert_eq!(itype(&mut lisp, "(list true false)"), "List<Bool>^Boxed");
        assert_eq!(itype(&mut lisp, "[true]"), "Vector<Bool>^Boxed");
        assert_eq!(lisp.eval("(first (list (int? 5) (fn? 5)))").unwrap(), "true");

        lisp.eval("(def flag true)").unwrap();
        lisp.eval("(def pick (fn [] (if flag 1 2)))").unwrap();
        assert_eq!(lisp.eval("(pick)").unwrap(), "1");
        lisp.eval("(def flag false)").unwrap();
        assert_eq!(lisp.eval("(pick)").unwrap(), "2");

        lisp.eval("(def id (fn [b] (if b 1 2)))").unwrap();
        assert_eq!(lisp.eval("(list (id true) (id false) (id (int? 5)))").unwrap(), "(1 2 1)");
        lisp.eval("(def loop-flag (fn [n] (loop [i 0 seen false] (if (< i n) (recur (+ i 1) (int? i)) seen))))").unwrap();
        assert_eq!(lisp.eval("(list (loop-flag 0) (loop-flag 3))").unwrap(), "(false true)");
    }

    #[test]
    fn a_proved_bool_argument_specializes_the_callee_on_its_value() {
        let mut lisp = new_bare();
        lisp.eval("(def my-not (fn [b] (if b false true)))").unwrap();
        lisp.eval("(def guard (fn [x] (if (my-not (int? x)) x (+ x 1))))").unwrap();
        assert_eq!(lisp.eval("(list (guard 5) (guard \"a\"))").unwrap(), "(6 a)");
        assert_eq!(itype(&mut lisp, "(guard 5)"), "Int^Native");
        assert_eq!(itype(&mut lisp, "(guard \"a\")"), "String^Boxed");
        assert_eq!(itype(&mut lisp, "(my-not (int? 5))"), "Bool^Native");

        lisp.eval("(def pick (fn [flag a b] (if flag a b)))").unwrap();
        assert_eq!(itype(&mut lisp, "(pick true 1 \"a\")"), "Int^Native");
        assert_eq!(itype(&mut lisp, "(pick false 1 \"a\")"), "String^Boxed");
        assert_eq!(lisp.eval("(list (pick true 1 \"a\") (pick false 1 \"a\") (pick (= 1 1) 1 \"a\") (pick (= 1 2) 1 \"a\"))").unwrap(),
            "(1 a 1 a)");

        lisp.eval("(def call-if (fn [flag f] (if flag (f) f)))").unwrap();
        assert_eq!(lisp.eval("(call-if (fn? 5) 5)").unwrap(), "5");
        assert_eq!(lisp.eval("(call-if (my-not (int? 5)) 5)").unwrap(), "5");
        assert_eq!(lisp.eval("(call-if true (fn [] 7))").unwrap(), "7");

        lisp.eval("(def flip (fn [flag n] (if (= n 0) flag (flip (my-not flag) (- n 1)))))").unwrap();
        assert_eq!(lisp.eval("(list (flip true 3) (flip true 4) (flip false 1))").unwrap(), "(false true true)");
        lisp.eval("(def both (fn [a b] (if a (if b 1 2) (if b 3 4))))").unwrap();
        assert_eq!(lisp.eval("(list (both true true) (both true false) (both false true) (both false false) (both (= 1 1) false))").unwrap(),
            "(1 2 3 4 2)");

        lisp.eval("(def apply1 (fn [f x] (f x)))").unwrap();
        assert_eq!(lisp.eval("(list (apply1 my-not true) (apply1 my-not false) (apply1 my-not nil))").unwrap(), "(false true true)");
    }

    #[test]
    fn a_type_predicate_that_is_not_statically_decided_keeps_both_arms() {
        let mut lisp = new_bare();
        lisp.eval("(def kind (fn [x] (if (int? x) :int (if (string? x) :str (if (nil? x) :nil (if (list? x) :list :other))))))").unwrap();
        for (form, want) in [
            ("(kind 1)", ":int"), ("(kind \"a\")", ":str"), ("(kind nil)", ":nil"), ("(kind (list 1))", ":list"),
            ("(kind '())", ":list"), ("(kind 2.5)", ":other"), ("(kind [1])", ":other"),
            ("(kind (first (list 1 \"a\")))", ":int"), ("(kind (first (list \"a\" 1)))", ":str"),
            ("(kind (get {:a 1} :b))", ":nil"),
        ] {
            assert_eq!(lisp.eval(form).unwrap(), want, "{form}");
        }

        lisp.eval("(def num (fn [x] (if (number? x) (if (int? x) :int :float) :nan)))").unwrap();
        assert_eq!(lisp.eval("(num (+ 1 (first (list 2.5 \"a\"))))").unwrap(), ":float");
        assert_eq!(lisp.eval("(num (+ 1 (first (list 2 \"a\"))))").unwrap(), ":int");

        lisp.eval("(def end? (fn [y] (if (nil? y) :end :more)))").unwrap();
        lisp.eval("(def tail (fn [xs] (if (empty? xs) nil (rest xs))))").unwrap();
        assert_eq!(lisp.eval("(end? (tail (list 1 2)))").unwrap(), ":more");
        assert_eq!(lisp.eval("(end? (tail (list)))").unwrap(), ":end");

        lisp.eval("(def G \"x\")").unwrap();
        lisp.eval("(def g (fn [] (if (string? G) 1 2)))").unwrap();
        assert_eq!(lisp.eval("(g)").unwrap(), "1");
        lisp.eval("(def G (list 1))").unwrap();
        assert_eq!(lisp.eval("(g)").unwrap(), "2");
        lisp.eval("(def h (fn [] (let [x G] (if (list? x) 1 2))))").unwrap();
        assert_eq!(lisp.eval("(h)").unwrap(), "1");
        lisp.eval("(def G {:a 1})").unwrap();
        assert_eq!(lisp.eval("(h)").unwrap(), "2");
    }

    #[test]
    fn a_decided_branch_inside_a_loop_and_a_nested_if_still_merges_correctly() {
        let mut lisp = new_bare();
        lisp.eval("(def sum-to (fn [n] (loop [i 0 acc 0] (if (< i n) (recur (+ i 1) (if (int? acc) (+ acc i) 0)) acc))))").unwrap();
        assert_eq!(lisp.eval("(sum-to 5)").unwrap(), "10");
        lisp.eval("(def nest (fn [x c] (let [y (if c (if (string? x) 1 2) 3)] (+ y (if (int? x) 10 20)))))").unwrap();
        assert_eq!(lisp.eval("(nest 5 true)").unwrap(), "12");
        assert_eq!(lisp.eval("(nest 5 false)").unwrap(), "13");
        assert_eq!(lisp.eval("(nest \"s\" true)").unwrap(), "21");
        lisp.eval("(def both (fn [x] (if (int? x) (if (int? x) 1 2) (if (string? x) 3 4))))").unwrap();
        assert_eq!(lisp.eval("(list (both 1) (both \"a\") (both 2.5))").unwrap(), "(1 3 4)");
    }

    #[test]
    fn cons_does_not_keep_an_extra_reference_to_a_boxed_head_or_tail() {
        let mut lisp = new_bare();
        lisp.eval("(def xs (list 1 2))").unwrap();
        lisp.eval("(def k (str \"a\" \"b\"))").unwrap();
        let (xs0, k0) = (lisp.global_refcount("xs").unwrap(), lisp.global_refcount("k").unwrap());
        lisp.eval("(def any-head (fn [v] (count (cons (first (list v 1)) (list 9)))))").unwrap();
        for form in ["(count (cons xs (list 9)))", "(count (cons k (list)))", "(any-head k)",
                     "(count (cons 1 k))", "(count (cons k k))", "(count (cons xs xs))"] {
            lisp.eval(form).unwrap();
            assert_eq!(lisp.global_refcount("xs").unwrap(), xs0, "{form} moved xs's refcount");
            assert_eq!(lisp.global_refcount("k").unwrap(), k0, "{form} moved k's refcount");
        }
    }

    #[test]
    fn collection_operators_leave_their_operands_refcounts_unchanged() {
        let mut lisp = new_bare();
        for def in [
            "(deftype R [a])",
            "(def k (str \"a\" \"b\"))",
            "(def xs (list 1 2))",
            "(def v [1 2])",
            "(def m {:a 1 :b 2})",
            "(def st #{1 2})",
            "(def r (R. 5))",
            "(def any-of (fn [x] (first (list x 1))))",
            "(def conj-any (fn [c e] (count (conj c e))))",
            "(def assoc-any (fn [c a b] (count (assoc c a b))))",
            "(def get-any (fn [c a] (get c a)))",
        ] {
            lisp.eval(def).unwrap();
        }
        let probes = ["k", "xs", "v", "m", "st", "r"];
        let base: Vec<i32> = probes.iter().map(|p| lisp.global_refcount(p).unwrap()).collect();
        let forms = [
            "(count (list k xs v m st r))",
            "(count (cons k xs))", "(count (cons xs xs))", "(count (cons v (list)))", "(count (cons (any-of k) xs))",
            "(count (concat xs xs))", "(count (concat xs (list k)))", "(count (concat xs v))", "(count (concat (list k) [k]))",
            "(count xs)", "(first xs)", "(first (list k))", "(count (first (list xs)))", "(count (rest xs))", "(count (rest (list k k)))",
            "(count (seq xs))", "(nth xs 0)", "(nth (list k k) 1)", "(count (conj xs k))", "(count (conj xs v))", "(empty? xs)",
            "(count [k xs v m st r])", "(count (vec k xs))", "(count v)", "(count (conj v k))", "(count (conj v xs))",
            "(count (assoc v 0 k))", "(count (assoc v 0 xs))", "(nth v 0)", "(nth [k k] 1)", "(get v 0)", "(get [k] 0)",
            "(count (get [xs] 0))", "(first v)", "(first [k])", "(count (rest v))", "(count (rest [k k]))", "(count (seq v))",
            "(count (seq [k]))", "(empty? v)", "(contains? v 0)",
            "(count {:a k :b xs :c v :d m :e st :f r})", "(count {k 1})", "(count (hash-map :a k :b xs))", "(count m)",
            "(count (assoc m :z k))", "(count (assoc m :z xs))", "(count (assoc m k 1))", "(count (assoc m :a k))",
            "(get m :a)", "(get {:a k} :a)", "(count (get {:a xs} :a))", "(get m k)", "(count (dissoc m :a))",
            "(count (dissoc {:a k} :a))", "(count (dissoc {k 1} k))", "(count (keys m))", "(count (keys {k 1}))",
            "(count (vals m))", "(count (vals {:a k :b xs}))", "(count (merge m m))", "(count (merge m {:q k}))",
            "(count (merge {:q k} m))", "(contains? m :a)", "(contains? m k)", "(empty? m)",
            "(count #{k})", "(count (hash-set k \"z\"))", "(count st)", "(count (conj st k))", "(count (conj #{k} k))",
            "(count (disj st 1))", "(count (disj #{k} k))", "(contains? st 1)", "(contains? #{k} k)",
            "(count (union st st))", "(count (union st #{k}))", "(count (intersection st st))",
            "(count (intersection #{k} #{k}))", "(count (difference st #{1}))", "(count (difference #{k} st))", "(empty? st)",
            "(count (R. k))", "(.a (R. k))", "(count (.a (R. xs)))", "(.a r)", "(get r :a)", "(get (R. k) :a)",
            "(count (assoc r :a k))", "(count (assoc (R. k) :a xs))",
            "(count (str k k))", "(count (str xs v m st))",
            "(conj-any xs k)", "(conj-any v k)", "(conj-any st k)", "(conj-any v xs)",
            "(assoc-any m :z k)", "(assoc-any v 0 k)", "(assoc-any m k xs)", "(assoc-any r :a k)",
            "(get-any m :a)", "(get-any v 0)", "(get-any {:a k} :a)", "(count (get-any [xs] 0))",
        ];
        let mut moved = Vec::new();
        for form in forms {
            if let Err(e) = lisp.eval(form) {
                moved.push(format!("{form} failed: {e}"));
                continue;
            }
            for (p, b) in probes.iter().zip(&base) {
                let now = lisp.global_refcount(p).unwrap();
                if now != *b {
                    moved.push(format!("{form} moved {p}: {b} -> {now}"));
                }
            }
        }
        let now: Vec<i32> = probes.iter().map(|p| lisp.global_refcount(p).unwrap()).collect();
        assert!(moved.is_empty(), "base {base:?}, now {now:?}\n{}", moved.join("\n"));
    }

    #[test]
    fn a_closure_does_not_keep_an_extra_reference_to_a_boxed_capture() {
        let mut lisp = new_bare();
        lisp.eval("(def k (str \"a\" \"b\"))").unwrap();
        lisp.eval("(def xs (list 1 2))").unwrap();
        let (k0, xs0) = (lisp.global_refcount("k").unwrap(), lisp.global_refcount("xs").unwrap());
        lisp.eval("(def mk (fn [c] (fn [] (count c))))").unwrap();
        lisp.eval("(def mk2 (fn [a b] (fn [] (+ (count a) (count b)))))").unwrap();
        for form in ["((mk k))", "((mk xs))", "((mk2 k xs))", "((mk2 xs xs))",
                     "(let [c xs] ((fn [] (count c))))", "(count (list (mk k) (mk xs)))"] {
            lisp.eval(form).unwrap();
            assert_eq!(lisp.global_refcount("k").unwrap(), k0, "{form} moved k's refcount");
            assert_eq!(lisp.global_refcount("xs").unwrap(), xs0, "{form} moved xs's refcount");
        }
    }

    /// An owned value flowing into a phi while still live after the merge
    /// keeps its own reference, so the phi gets a retained one. `(or a 5)`
    /// is `(let [v a] (if v v 5))`: `a` used to be released at its last use
    /// AND through `m`, freeing the box both still aliased. A second phi
    /// taking the same value on one edge (`(loop [x a y a] …)`) is the
    /// same transfer counted twice.
    #[test]
    fn a_phi_input_used_after_the_merge_is_not_double_released() {
        let mut lisp = new_bare();
        lisp.eval("(def xs (list 1 2))").unwrap();
        let xs0 = lisp.global_refcount("xs").unwrap();
        lisp.eval("(def g (fn [c] (let [a xs m (if c a (list 9))] (list (count m) (count a)))))").unwrap();
        lisp.eval("(def h (fn [n] (let [a xs] (loop [x a y a i n] (if (> i 0) (recur y x (- i 1)) (count x))))))").unwrap();
        for form in ["(g true)", "(g false)", "(h 0)", "(h 3)"] {
            lisp.eval(form).unwrap();
            assert_eq!(lisp.global_refcount("xs").unwrap(), xs0, "{form} moved xs's refcount");
        }
    }

    /// The old value of a loop variable the `recur` path never reads dies on
    /// the edge into that path — one release per iteration, or the loop
    /// leaks a list every time round.
    #[test]
    fn a_loop_variable_unused_on_the_recur_path_is_released_each_iteration() {
        let mut lisp = new_bare();
        lisp.eval("(def xs (list 1 2))").unwrap();
        let xs0 = lisp.global_refcount("xs").unwrap();
        assert_eq!(lisp.eval("(count (loop [i 0 acc xs] (if (< i 3) (recur (+ i 1) (list i)) acc)))").unwrap(), "1");
        assert_eq!(lisp.global_refcount("xs").unwrap(), xs0);
    }

    /// The record `spin` shape, watched through a global: the entry retain
    /// that makes the borrowed param an owned loop variable is paid back by
    /// the first iteration's release.
    #[test]
    fn a_self_recursive_loop_releases_the_previous_iterations_record() {
        let mut lisp = new_bare();
        lisp.eval("(deftype P [x@Int])").unwrap();
        lisp.eval("(def p0 (P. 0))").unwrap();
        let p0 = lisp.global_refcount("p0").unwrap();
        lisp.eval("(def spin (fn [p@P n@Int] (if (> n 0) (spin (P. (+ (.x p) 1)) (- n 1)) (.x p))))").unwrap();
        assert_eq!(lisp.eval("(spin p0 3)").unwrap(), "3");
        assert_eq!(lisp.global_refcount("p0").unwrap(), p0);
        assert_eq!(lisp.eval("(spin p0 0)").unwrap(), "0");
        assert_eq!(lisp.global_refcount("p0").unwrap(), p0);
    }

    // ============================================================================
    // Introspection — (type x) / (inferred-type e)
    // ============================================================================

    #[test]
    fn test_type_reports_the_runtime_tag_as_a_keyword() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(type 5)").unwrap(), ":Int");
        assert_eq!(lisp.eval("(type 1.5)").unwrap(), ":Float");
        assert_eq!(lisp.eval("(type \\a)").unwrap(), ":Char");
        assert_eq!(lisp.eval("(type true)").unwrap(), ":Bool");
        assert_eq!(lisp.eval("(type \"hi\")").unwrap(), ":String");
        assert_eq!(lisp.eval("(type :k)").unwrap(), ":Keyword");
        assert_eq!(lisp.eval("(type nil)").unwrap(), ":Nil");
        assert_eq!(lisp.eval("(type (list 1 2))").unwrap(), ":List");
        assert_eq!(lisp.eval("(type [1 2])").unwrap(), ":Vector");
        assert_eq!(lisp.eval("(type {:a 1})").unwrap(), ":Map");
        assert_eq!(lisp.eval("(type (hash-set 1))").unwrap(), ":Set");
        assert_eq!(lisp.eval("(type (fn [x] x))").unwrap(), ":Function");
        assert_eq!(lisp.eval("(type (make-array Int 2))").unwrap(), ":Array");
    }

    #[test]
    fn test_type_of_a_record_is_its_own_name_not_record() {
        // One TAG_RECORD for every deftype, so the tag alone would answer
        // `:Record` for all of them — the def table supplies the name.
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(type (Point. 1 2))").unwrap(), ":Point");
        lisp.eval("(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int]))").unwrap();
        assert_eq!(lisp.eval("(type (Circle. 3))").unwrap(), ":Circle",
            "a defsum variant answers with the VARIANT, which is the record");
    }

    #[test]
    fn test_type_result_is_a_comparable_keyword() {
        // The reason (type x) returns a keyword rather than a string: it is
        // usable as a value, not just printable.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(= (type 5) :Int)").unwrap(), "true");
        assert_eq!(lisp.eval("(= (type 5) (type 6))").unwrap(), "true");
        assert_eq!(lisp.eval("(= (type 5) (type 5.0))").unwrap(), "false");
    }

    #[test]
    fn test_type_cannot_see_the_representation() {
        // Documented limitation: (type x) reads the runtime TAG, so a native
        // Int and a boxed Int are indistinguishable. `(inferred-type e)` is the half
        // that can tell them apart.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x@Int] (type x)))").unwrap();
        assert_eq!(lisp.eval("(f 5)").unwrap(), ":Int");
        lisp.eval("(def g (fn [x] (type x)))").unwrap();
        assert_eq!(lisp.eval("(g 5)").unwrap(), ":Int");
    }

    #[test]
    fn test_inferred_type_reports_the_static_type_and_representation() {
        // The answer is DATA — `{:type "Int" :rep :Native}` — so it is read
        // with `get` rather than string-matched. That is also why these
        // assertions do not depend on map key ORDER, which is a HashMap's to
        // choose and would otherwise make every one of them flaky.
        let mut lisp = new_bare();
        for (expr, ty, rep) in [
            ("5",                 "Int",              ":Native"),
            ("1.5",               "Float",            ":Native"),
            ("\"hi\"",             "String",           ":Boxed"),
            ("(list 1 2)",        "List<Int>",        ":Boxed"),
            ("[1 2]",             "Vector<Int>",      ":Boxed"),
            // a phi over two branches is where a union actually shows up
            ("(if (= 1 1) 1 \"s\")",  "(Int | String)",   ":Boxed"),
        ] {
            assert_eq!(lisp.eval(&format!("(get (inferred-type {expr}) :type)")).unwrap(), ty,
                ":type of {expr}");
            assert_eq!(lisp.eval(&format!("(get (inferred-type {expr}) :rep)")).unwrap(), rep,
                ":rep of {expr}");
        }
        // …and the rep keyword is a VALUE, comparable with `=`.
        assert_eq!(lisp.eval("(= :Native (get (inferred-type 5) :rep))").unwrap(), "true");
    }

    #[test]
    fn assoc_preserves_the_element_tag_for_every_scalar_type() {
        // Characterization, NOT a regression test — read the note below
        // before trusting it to pin anything.
        //
        // `assoc` on a vector goes through `Operator::Assoc` and
        // `runtime_poly_assoc`. It does NOT reach `Operator::VectorSet`:
        // only `("vec", VectorNew)` has a source-name mapping, and nothing in
        // `src/` constructs `VectorGet`/`VectorSet` at all — they are dead
        // code, the same status as `Operator::ListHead`.
        //
        // That matters because `VectorSet` *does* contain the boxing-by-LLVM-
        // value-kind defect (`is_pointer_value()` else `box_int`, which
        // cannot tell native Char, Bool and Int apart — they are all `i64`).
        // It was fixed 2026-08-23b, but **an A/B confirmed the pre-fix build
        // passes this test too**, because this test never reaches it. Anyone
        // waking `VectorSet` needs a test that actually constructs the
        // instruction; this one will not warn them.
        //
        // What it does cover is worth having on its own: the polymorphic
        // assoc path preserving the runtime TAG of each scalar type.
        // `(type x)` is the runtime tag, so it asserts what was stored rather
        // than what it prints as.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(type (nth (assoc [1 2] 0 \\a) 0))").unwrap(), ":Char");
        assert_eq!(lisp.eval("(nth (assoc [1 2] 0 \\a) 0)").unwrap(), "\\a");
        assert_eq!(lisp.eval("(type (nth (assoc [1 2] 0 true) 0))").unwrap(), ":Bool");
        assert_eq!(lisp.eval("(type (nth (assoc [1 2] 0 7) 0))").unwrap(), ":Int");
        assert_eq!(lisp.eval("(type (nth (assoc [1 2] 0 1.5) 0))").unwrap(), ":Float");
    }

    #[test]
    fn test_inferred_type_answers_per_specialized_clone() {
        // The reason it is an instruction resolved after inference rather
        // than a build-time constant fold: ONE source form, one answer per
        // clone. This is what makes it the acceptance test for a
        // monomorphization claim.
        let mut lisp = new_bare();
        lisp.eval("(def g (fn [x] (get (inferred-type x) :type)))").unwrap();
        assert_eq!(lisp.eval("(g 5)").unwrap(), "Int");
        assert_eq!(lisp.eval("(g \"s\")").unwrap(), "String");
        assert_eq!(lisp.eval("(g 1.5)").unwrap(), "Float");
    }

    #[test]
    fn test_inferred_type_names_records_and_sum_variants() {
        let mut lisp = new_bare();
        lisp.eval("(deftype Point [x@Int y@Int])").unwrap();
        assert_eq!(lisp.eval("(get (inferred-type (Point. 1 2)) :type)").unwrap(), "Point",
            "the def table is reachable, so not #<record:N>");
    }

    #[test]
    fn test_inferred_type_separates_the_lying_access_op_from_the_honest_query_op() {
        // The pair this instrument exists to make visible
        // (partial-operations-and-optional-types.md §3.3): `nth` declares the
        // bare element type today and returns nil out of range — a confessed
        // lie — while `get` is honest about being partial. Phase 3 makes the
        // FIRST of these true by trapping; when it lands, this assertion is
        // unchanged and the comment goes away.
        let mut lisp = new_bare();
        lisp.eval("(def v [1 2 3])").unwrap();
        assert_eq!(lisp.eval("(get (inferred-type (nth v 0)) :type)").unwrap(), "Int");
        assert_eq!(lisp.eval("(get (inferred-type (get {:a 1} :a)) :type)").unwrap(), "(Int | Nil)");
    }

    #[test]
    fn test_inferred_type_survives_the_runtime_specialization_path() {
        // A lambda handed to a HOF reaches codegen through
        // `runtime_specialize`, which runs its OWN pass pipeline — the same
        // place a Narrow used to hit its unreachable! arm (SP1 commit 1).
        // `lower_inferred_type` has to be in both pipelines or this panics.
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(map (fn [x] (get (inferred-type x) :type)) (list 1 2))").unwrap(),
            "(Int Int)");
        assert_eq!(lisp.eval("(map (fn [x] (get (inferred-type x) :rep)) (list 1 2))").unwrap(),
            "(:Native :Native)");
        assert_eq!(lisp.eval("(map (fn [x] (get (inferred-type x) :type)) (list \"a\"))").unwrap(),
            "(String)");
    }

    #[test]
    fn test_inferred_type_is_arity_checked() {
        let mut lisp = new_bare();
        assert!(lisp.eval("(inferred-type)").is_err());
        assert!(lisp.eval("(inferred-type 1 2)").is_err());
    }

    #[test]
    fn test_fn_type_reports_specializations_and_call_resolution() {
        // The instrument phase 5 exists for. It answers DATA, so every
        // assertion below is a `get`, not a string match — and none of them
        // depends on map key order.
        let mut lisp = new_bare();
        lisp.eval("(def fib (fn [n] (if (<= n 1) 1 (+ (fib (- n 1)) (fib (- n 2))))))").unwrap();
        assert_eq!(lisp.eval("(fib 10)").unwrap(), "89");

        assert_eq!(lisp.eval("(get (fn-type fib) :name)").unwrap(), ":fib");
        assert_eq!(lisp.eval("(count (get (fn-type fib) :specializations))").unwrap(), "1",
            "one concrete call site, one Canonical clone");

        // The specialization monomorphized: Int^Native in and out.
        lisp.eval("(def s (first (get (fn-type fib) :specializations)))").unwrap();
        assert_eq!(lisp.eval("(get s :abi)").unwrap(), ":Canonical");
        assert_eq!(lisp.eval("(get (first (get s :params)) :type)").unwrap(), "Int");
        assert_eq!(lisp.eval("(get (first (get s :params)) :rep)").unwrap(), ":Native");
        assert_eq!(lisp.eval("(get (get s :returns) :type)").unwrap(), "Int");
        assert_eq!(lisp.eval("(get (get s :returns) :rep)").unwrap(), ":Native");

        // THE assertion. Both reverted `bake_for` attempts turned fib's two
        // self-calls from DirectCall into runtime dispatch — 2.4 ms to 413 ms
        // — and BOTH were caught only by the benchmark suite, indirectly and
        // late. This is that regression as a unit test.
        assert_eq!(lisp.eval("(get (get s :self-calls) :direct)").unwrap(), "2");
        assert_eq!(lisp.eval("(get (get s :self-calls) :indirect)").unwrap(), "0");
        // …and the same two calls seen as call KINDS, which is the half that
        // says WHICH SEAM codegen uses — the thing fix (b) must not change.
        assert_eq!(lisp.eval("(get (get s :calls) :direct)").unwrap(), "2");
        assert_eq!(lisp.eval("(get (get s :calls) :indirect)").unwrap(), "0");
        assert_eq!(lisp.eval("(get (get s :calls) :method)").unwrap(), "0");

        // The ORIGINAL is the before picture: the same two self-calls, but
        // through LoadGlobal + an indirect Call.
        assert_eq!(lisp.eval("(get (get (get (fn-type fib) :original) :self-calls) :indirect)")
            .unwrap(), "2");
    }

    #[test]
    fn test_fn_type_does_not_mistake_a_hof_call_for_a_self_call() {
        // Regression on the report itself. Counting every `Call` as an
        // indirect SELF-call is right for fib only by coincidence: the moment
        // a function takes a function ARGUMENT, its calls to that argument
        // are not self-calls. `(fn [f x] (f (f x)))` has two indirect calls
        // and ZERO self-calls, and conflating them would make the bake_for
        // detector fire on a HOF that never regressed — a false alarm in the
        // one test whose job is catching a silent perf cliff.
        //
        // The discriminator: an indirect call is a self-call only when its
        // callee SSA came from a `LoadGlobal` of this function's OWN name.
        let mut lisp = new_bare();
        lisp.eval("(def apply-twice (fn [f x] (f (f x))))").unwrap();
        assert_eq!(lisp.eval("(apply-twice (fn [y] (* y 2)) 5)").unwrap(), "20");
        lisp.eval("(def o (get (fn-type apply-twice) :original))").unwrap();
        assert_eq!(lisp.eval("(get (get o :self-calls) :indirect)").unwrap(), "0",
            "calls to the f PARAMETER are not self-calls");
        assert_eq!(lisp.eval("(get (get o :self-calls) :direct)").unwrap(), "0");
        assert_eq!(lisp.eval("(get (get o :calls) :indirect)").unwrap(), "2",
            "…but they ARE two indirect calls, and :calls says so");
    }

    #[test]
    fn test_fn_type_on_a_protocol_method_reports_the_stub_and_its_dispatch() {
        // The protocol dispatch seam — where fix (b) does most of its work,
        // and the reason a corpus workload cannot be only map/filter/reduce.
        //
        // LIMITATION, asserted rather than assumed: a protocol method NAME
        // binds to its synthesized STUB (body: one `MethodCall`), not to any
        // `extend-type` impl. The impls are separate functions with no global
        // binding, so `(fn-type bump)` cannot reach them and the impl's own
        // `Cell^Boxed -> Int^Native` boundary is NOT covered here. What IS
        // covered is the fact that matters most for (b): the call stayed an
        // unresolved `MethodCall`, i.e. it goes through dynamic dispatch.
        //
        // Reaching the impls would mean `fn-type` consulting the method table
        // for the name — worth doing before the corpus is used as (b)'s
        // acceptance test, since the impl side is exactly the boxing (b)
        // moves into the IR.
        let mut lisp = new_bare();
        lisp.eval("(deftype Cell [n@Int])").unwrap();
        lisp.eval("(defprotocol (Bump T) (bump [c] T))").unwrap();
        lisp.eval("(extend-type Cell (Bump Int) (bump [c] (+ (.n c) 1)))").unwrap();
        assert_eq!(lisp.eval("(bump (Cell. 1))").unwrap(), "2");

        lisp.eval("(def o (get (fn-type bump) :original))").unwrap();
        assert_eq!(lisp.eval("(get (get o :calls) :method)").unwrap(), "1",
            "the stub's body IS the dispatch");
        assert_eq!(lisp.eval("(get (get o :calls) :direct)").unwrap(), "0",
            "not devirtualized — this is the dynamic seam");
        assert_eq!(lisp.eval("(count (get (fn-type bump) :specializations))").unwrap(), "0",
            "a direct call does not specialize the STUB; see the note above");
    }

    #[test]
    fn test_fn_type_reaches_extend_type_impls_and_shows_the_dispatch_seam() {
        // The impls are reachable by the method NAME via the method table —
        // without this the corpus would cover the dispatch but not the impl,
        // and the impl is where fix (b)'s boxing lives.
        //
        // What it makes visible is the seam itself, as a DISAGREEMENT between
        // two separately recorded facts:
        //
        //   :declared-returns  Int^Boxed   <- the dispatch boundary's contract
        //   :specializations   Int^Native  <- what the impl actually returns
        //
        // Codegen reconciles those inline today. Fix (b) moves that into the
        // IR, and this assertion is what says the reconciliation still lands
        // in the same place afterwards.
        let mut lisp = new_bare();
        lisp.eval("(deftype Cell [n@Int])").unwrap();
        lisp.eval("(defprotocol (Bump T) (bump [c] T))").unwrap();
        lisp.eval("(extend-type Cell (Bump Int) (bump [c] (+ (.n c) 1)))").unwrap();
        assert_eq!(lisp.eval("(bump (Cell. 1))").unwrap(), "2");

        assert_eq!(lisp.eval("(count (get (fn-type bump) :impls))").unwrap(), "1");
        lisp.eval("(def i (first (get (fn-type bump) :impls)))").unwrap();
        assert_eq!(lisp.eval("(first (get i :dispatch))").unwrap(), "Cell");

        // The two halves of the seam.
        assert_eq!(lisp.eval("(get (get i :declared-returns) :rep)").unwrap(), ":Boxed",
            "the dispatch boundary is all-ptr by construction");
        lisp.eval("(def is (first (get i :specializations)))").unwrap();
        assert_eq!(lisp.eval("(get (get is :returns) :type)").unwrap(), "Int");
        assert_eq!(lisp.eval("(get (get is :returns) :rep)").unwrap(), ":Native",
            "…while the impl clone answers natively — codegen bridges these inline");
        assert_eq!(lisp.eval("(get (first (get is :params)) :type)").unwrap(), "Cell");
    }

    #[test]
    fn a_call_with_the_wrong_number_of_arguments_is_an_error() {
        let mut lisp = new_bare();
        lisp.eval("(def add2 (fn [a b] (+ a b)))").unwrap();
        let err = |r: anyhow::Result<String>| r.unwrap_err().to_string();
        assert!(err(lisp.eval("(add2 1 2 3)")).contains("add2 takes 2 argument(s), got 3"));
        assert!(err(lisp.eval("(add2 1)")).contains("add2 takes 2 argument(s), got 1"));
        assert!(err(lisp.eval("((fn [a b] a) 1)")).contains("takes 2 argument(s), got 1"));
        assert!(err(lisp.eval("(let [f add2] (f 1 2 3))")).contains("takes 2 argument(s), got 3"));
        assert!(err(lisp.eval("(let [f +] (f 1 2 3))")).contains("takes 2 argument(s), got 3"));
        lisp.eval("(def ap3 (fn [f] (f 1 2 3)))").unwrap();
        lisp.eval("(def ap1 (fn [f] (f 1)))").unwrap();
        assert!(err(lisp.eval("(ap3 add2)")).contains("takes 2 argument(s), got 3"));
        assert!(err(lisp.eval("(ap1 add2)")).contains("takes 2 argument(s), got 1"));
        assert!(err(lisp.eval("(ap3 +)")).contains("takes 2 argument(s), got 3"));
        assert_eq!(lisp.eval("(ap3 (fn [a & r] (count r)))").unwrap(), "2");
        assert_eq!(lisp.eval("(add2 1 2)").unwrap(), "3");
    }

    #[test]
    fn fixed_arity_primops_are_first_class_values() {
        let mut lisp = new_bare();
        lisp.eval("(def ap1 (fn [f x] (f x)))").unwrap();
        lisp.eval("(def ap2 (fn [f x y] (f x y)))").unwrap();
        lisp.eval("(def ap3 (fn [f x y z] (f x y z)))").unwrap();
        assert_eq!(lisp.eval("(ap1 nil? nil)").unwrap(), "true");
        assert_eq!(lisp.eval("(ap1 nil? 1)").unwrap(), "false");
        assert_eq!(lisp.eval("(ap1 int? 1)").unwrap(), "true");
        assert_eq!(lisp.eval("(ap1 string? 1)").unwrap(), "false");
        assert_eq!(lisp.eval("(ap1 keys {:a 1})").unwrap(), "(:a)");
        assert_eq!(lisp.eval("(ap1 char-int \\a)").unwrap(), "97");
        assert_eq!(lisp.eval("(ap2 cons 1 (list 2))").unwrap(), "(1 2)");
        assert_eq!(lisp.eval("(ap2 get {:a 1} :a)").unwrap(), "1");
        assert_eq!(lisp.eval("(ap2 contains? {:a 1} :b)").unwrap(), "false");
        assert_eq!(lisp.eval("(ap2 dissoc {:a 1 :b 2} :a)").unwrap(), "{:b 2}");
        assert_eq!(lisp.eval("(ap2 mod 17 5)").unwrap(), "2");
        assert_eq!(lisp.eval("(ap3 assoc {} :k 1)").unwrap(), "{:k 1}");
        assert!(lisp.eval("(let [f nil?] (f 1 2))").unwrap_err().to_string()
            .contains("takes 1 argument(s), got 2"));
    }

    #[test]
    fn a_global_defined_after_the_function_reading_it_is_unboxed_at_the_use() {
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [n] (- n T0)))").unwrap();
        lisp.eval("(def g (fn [x] (* x F0)))").unwrap();
        lisp.eval("(def h (fn [n] (if B0 (+ n T0) 0)))").unwrap();
        lisp.eval("(def k (fn [n] (if (< n T0) T0 n)))").unwrap();
        lisp.eval("(def T0 5)").unwrap();
        lisp.eval("(def F0 2.5)").unwrap();
        lisp.eval("(def B0 true)").unwrap();
        assert_eq!(lisp.eval("(f 10)").unwrap(), "5");
        assert_eq!(lisp.eval("(g 2.0)").unwrap(), "5.0");
        assert_eq!(lisp.eval("(h 1)").unwrap(), "6");
        assert_eq!(lisp.eval("(k 1)").unwrap(), "5");
        assert_eq!(lisp.eval("(k 9)").unwrap(), "9");
    }

    #[test]
    fn test_def_of_a_native_call_result_boxes_at_the_store() {
        // `one-abi-source-of-truth.md` fix (b), first slice. A `DirectCall`
        // whose result is `Rep::Native` used to be handed straight to
        // `runtime_set_var` as an `i64`: "Call parameter type does not match
        // function signature". Both ends were individually correct — the
        // callee really does return `Int^Native`, `runtime_set_var` really
        // does take a ptr — and nothing reconciled them.
        //
        // The reconciliation is an `Instruction::Box` inserted by
        // `normalize_operand_reps`, NOT an inline box in `emit_store_global`.
        // That is not a style preference: `runtime_set_var` increfs its
        // argument (it borrows), so a box codegen invented would sit at
        // refcount 1 + 1 with nothing to release it — `RefCountOptimizer` is
        // an IR pass keyed on `SsaId` and cannot see a value codegen made up.
        // In the IR it gets its retain/release from the pass whose job that is.
        let mut lisp = new_bare();
        lisp.eval("(def f (fn [x@Int] (+ x 1)))").unwrap();
        assert_eq!(lisp.eval("(def r (f 1))").unwrap(), "2");
        assert_eq!(lisp.eval("r").unwrap(), "2");
        // …and the stored value is still usable as an Int afterwards, which is
        // why the Box keeps the operand's TYPE and changes only its rep
        // (`Int^Boxed`, not `Any` — a global's recorded type is what the next
        // line's LoadGlobal reads).
        assert_eq!(lisp.eval("(+ r 10)").unwrap(), "12");
        // Float too — the same seam, a different native rep.
        lisp.eval("(def g (fn [x@Float] (* x 2.0)))").unwrap();
        assert_eq!(lisp.eval("(def rf (g 1.5))").unwrap(), "3.0");
        assert_eq!(lisp.eval("(+ rf 1.0)").unwrap(), "4.0");
    }

    #[test]
    fn test_pprint_breaks_only_where_a_collection_nests() {
        // `println` puts a nested value on ONE line, which is unreadable past
        // two levels — and `(fn-type f)` answers exactly that. `pprint` breaks
        // a collection across lines ONLY when it contains another collection,
        // so a leaf like `{:type "Int" :rep :Native}` stays inline where the
        // break would be pure noise.
        let mut lisp = new_full_lisp(); // pp-str lives past the minimal subset
        // leaf collections: inline, no newline at all
        assert_eq!(lisp.eval("(pp-str [1 2 3] 0)").unwrap(), "[1 2 3]");
        assert_eq!(lisp.eval("(pp-str (list 1 2) 0)").unwrap(), "(1 2)");
        // nesting: broken, and the inner leaf still inline
        assert_eq!(lisp.eval("(pp-str [[1 2]] 0)").unwrap(), "[\n  [1 2]\n]");
        // strings are QUOTED, unlike the ordinary printer — `{:type "Int"}`
        // and a bare `Int` are different answers and unquoted output cannot
        // say which one you got.
        assert_eq!(lisp.eval("(pp-str \"hi\" 0)").unwrap(), "\"hi\"");
        assert_eq!(lisp.eval("(pp-str [\"a\"] 0)").unwrap(), "[\"a\"]");
        // empty collections do not sprout a blank line
        assert_eq!(lisp.eval("(pp-str [] 0)").unwrap(), "[]");
        assert_eq!(lisp.eval("(pp-str {} 0)").unwrap(), "{}");
    }

    #[test]
    fn test_pprint_formats_a_scalar_with_no_boxing_workaround() {
        // `pprint` used to route its argument through `pp-boxed`
        // (`(first (list x) nil)` — a union, whose rep is boxed and which
        // `meet` cannot erase). Without it, a statically scalar argument
        // specialized `pp-str` with `x@Int` and its UNREACHABLE `(keys x)`
        // branch was compiled against an Int receiver: `runtime_map_keys(i64)`,
        // an LLVM verification failure.
        //
        // `one-abi-source-of-truth.md` fix (b) removed the need: the map/set
        // operators declare their receiver boxed (`Operator::boxed_arg_slots`)
        // instead of passing whatever `lookup_ssa_id` returns, so the dead
        // branch compiles and would merely trap if reached. `pp-boxed` is
        // deleted; this test is what stops it coming back.
        //
        // The other half of the old note — an annotation cannot WIDEN, so
        // `(@ x Any)` is elided — is a separate bug and is still open, pinned
        // by `an_annotation_can_widen_the_representation`.
        let mut lisp = new_full_lisp(); // pp-str lives past the minimal subset
        assert_eq!(lisp.eval("(pp-str 5 0)").unwrap(), "5",
            "a bare scalar reaches pp-str with no union wrapper");
        assert_eq!(lisp.eval("(pp-str \"hi\" 0)").unwrap(), "\"hi\"");
        // the shape that actually failed to compile: a dead collection branch
        // specialized on a scalar
        assert_eq!(lisp.eval("(do (defn pp2 [x] (if (map? x) (count (keys x)) (str x))) (pp2 5))")
            .unwrap(), "5");
        // …and a collection still formats through the same path
        assert_eq!(lisp.eval("(pp-str [[1]] 0)").unwrap(), "[\n  [1]\n]");
    }

    #[test]
    fn test_fn_type_impls_covers_intrinsic_rows_and_is_empty_for_a_plain_fn() {
        let mut lisp = new_bare();
        // `count` is an adopted polymorphic operator: user `Function` impls
        // (the seq cursors) alongside one `Intrinsic` row per builtin type.
        // Both kinds report, and the ORDER is sorted by dispatch type — the
        // `impls` vec itself is resolution-ordered (most-specific-wins),
        // which is a fact about dispatch, not a stable reporting order.
        let rows: usize = lisp.eval("(count (get (fn-type count) :impls))").unwrap().parse().unwrap();
        let row = |lisp: &mut Tantalisp, i: usize, form: &str|
            lisp.eval(&format!("(let [r (nth (get (fn-type count) :impls) {i})] {form})")).unwrap();
        let dispatches: Vec<String> = (0..rows).map(|i| row(&mut lisp, i, "(first (get r :dispatch))")).collect();
        assert!(dispatches.iter().any(|d| d == "VecSeq"), "a user Function row reports: {dispatches:?}");
        let intrinsics: Vec<String> = (0..rows).map(|i| row(&mut lisp, i, "(get r :intrinsic)")).collect();
        assert!(intrinsics.iter().any(|k| k == ":Count"),
            "a builtin row names its operator, and has no function: {intrinsics:?}");
        // A plain function has no rows, so the key is always present and a
        // corpus assertion never branches on what kind of name it was given.
        lisp.eval("(def plain (fn [x] x))").unwrap();
        assert_eq!(lisp.eval("(count (get (fn-type plain) :impls))").unwrap(), "0");
    }

    #[test]
    fn test_fn_type_original_is_the_uninferred_one() {
        // Originals are never inferred (they are the template every clone is
        // built from), so the `:original` row is all-`Any^Boxed` and its
        // self-calls go through LoadGlobal + an indirect Call. Reporting it
        // next to the specializations is what makes "did this monomorphize?"
        // answerable rather than a guess.
        let mut lisp = new_bare();
        lisp.eval("(def fib (fn [n] (if (<= n 1) 1 (+ (fib (- n 1)) (fib (- n 2))))))").unwrap();
        lisp.eval("(fib 5)").unwrap();
        lisp.eval("(def o (get (fn-type fib) :original))").unwrap();
        assert_eq!(lisp.eval("(get (first (get o :params)) :type)").unwrap(), "Any");
        assert_eq!(lisp.eval("(get (first (get o :params)) :rep)").unwrap(), ":Boxed");
        assert_eq!(lisp.eval("(get (get o :self-calls) :direct)").unwrap(), "0");
        assert_eq!(lisp.eval("(get (get o :self-calls) :indirect)").unwrap(), "2");
    }

    #[test]
    fn test_fn_type_sees_a_second_specialization() {
        // Two concrete arg types, two Canonical clones — and the ORDER is
        // stable, because `specialization_cache` is a HashMap and an
        // unsorted report cannot be asserted on at all.
        let mut lisp = new_bare();
        lisp.eval("(def twice (fn [x] (+ x x)))").unwrap();
        lisp.eval("(twice 5)").unwrap();
        lisp.eval("(twice 1.5)").unwrap();
        assert_eq!(lisp.eval("(count (get (fn-type twice) :specializations))").unwrap(), "2");
        // sorted by (abi, param types) — Float before Int, deterministically
        lisp.eval("(def ss (get (fn-type twice) :specializations))").unwrap();
        assert_eq!(lisp.eval("(get (first (get (nth ss 0) :params)) :type)").unwrap(), "Float");
        assert_eq!(lisp.eval("(get (first (get (nth ss 1) :params)) :type)").unwrap(), "Int");
    }

    #[test]
    fn test_fn_type_is_function_only_and_arity_checked() {
        // Function-only by construction: there is no specialization or call
        // resolution to report about an expression, which is exactly why the
        // family splits `(inferred-type e)` from `(fn-type f)`.
        let mut lisp = new_bare();
        assert!(lisp.eval("(fn-type)").is_err());
        assert!(lisp.eval("(fn-type (+ 1 2))").is_err(), "not a name");
        assert!(lisp.eval("(fn-type nope)").is_err(), "unknown name");
        lisp.eval("(def x 5)").unwrap();
        assert!(lisp.eval("(fn-type x)").is_err(), "a non-function global");
    }

    // ============================================================================
    // Defaulted arities — phase 3a of partial-operations-and-optional-types
    // ============================================================================

    #[test]
    fn test_defaulted_arity_returns_the_default_on_a_miss() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(nth [1 2 3] 1 99)").unwrap(), "2");
        assert_eq!(lisp.eval("(nth [1 2 3] 5 99)").unwrap(), "99");
        assert_eq!(lisp.eval("(nth (list 1 2) 5 :none)").unwrap(), ":none");
        assert_eq!(lisp.eval("(nth [1 2] -1 99)").unwrap(), "99",
            "a negative index is out of range, not a huge unsigned one");
        assert_eq!(lisp.eval("(first [1 2] 99)").unwrap(), "1");
        assert_eq!(lisp.eval("(first [] 99)").unwrap(), "99");
        assert_eq!(lisp.eval("(first nil 99)").unwrap(), "99");
        assert_eq!(lisp.eval("(get {:a 1} :a 0)").unwrap(), "1");
        assert_eq!(lisp.eval("(get {:a 1} :zz 0)").unwrap(), "0");
        assert_eq!(lisp.eval("(get [10 20] 5 :oob)").unwrap(), ":oob");
        assert_eq!(lisp.eval("(char-at \"abc\" 0 \\?)").unwrap(), "\\a");
        assert_eq!(lisp.eval("(char-at \"abc\" 9 \\?)").unwrap(), "\\?");
    }

    #[test]
    fn test_defaulted_arity_types_the_result_as_t_join_default() {
        // The ONE rule §3.1 promises: `T ⊔ typeof(d)`. A non-nil default
        // therefore REMOVES the union `get` carries at the bare arity, and a
        // nil default derives the optional type instead of special-casing it.
        let mut lisp = new_bare();
        assert_eq!(itype(&mut lisp, "(get {:a 1} :zz 0)"), "Int^Boxed",
            "a concrete default sheds the Nil the bare `get` carries");
        assert_eq!(itype(&mut lisp, "(get {:a 1} :zz)"), "(Int | Nil)^Boxed",
            "…which the bare arity still has");
        assert_eq!(itype(&mut lisp, "(nth [1 2] 5 99)"), "Int^Boxed");
        // A nil default DERIVES the optional type — `(? Char)`, spelled out.
        //
        // This read `(Char | List<Bottom>)` between phases 3a and 2, because a
        // nil LITERAL was typed `List(Bottom)` under the '()-is-nil
        // identification. Phase 2 gave `'()` its own value, so `Constant::Nil`
        // is `Type::Nil` and the union says what it means. The fix landed at
        // the SOURCE, which is why it was left alone in 3a rather than
        // papered over at the join.
        assert_eq!(itype(&mut lisp, "(char-at \"a\" 0 nil)"),
            "(Char | Nil)^Boxed");
    }

    #[test]
    fn test_first_with_a_default_dispatches_through_user_seq_impls() {
        // `first` is the one member of the family with real user impls, so
        // its defaulted arity is DESUGARED to `(if (seq xs) (first xs) d)`
        // rather than given an Intrinsic dispatch row — a row would answer
        // for a receiver whose arity-1 answer comes from a Function impl.
        // `String`/`VecSeq`/`StrSeq` in core.tlsp are exactly that case, and
        // an Intrinsic row silently returned the DEFAULT for all of them.
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(first \"abc\" \\?)").unwrap(), "\\a");
        assert_eq!(lisp.eval("(first \"\" \\?)").unwrap(), "\\?");
        assert_eq!(lisp.eval("(first (seq [1 2]) 99)").unwrap(), "1", "VecSeq receiver");
        assert_eq!(lisp.eval("(first (seq []) 99)").unwrap(), "99");
        // …and the aliases come along, because they seed the same rows.
        assert_eq!(lisp.eval("(head [1] 9)").unwrap(), "1");
        assert_eq!(lisp.eval("(car [] 9)").unwrap(), "9");
    }

    #[test]
    fn test_get_with_a_default_reaches_records_and_sets() {
        let mut lisp = new_bare();
        lisp.eval("(deftype P [x@Int])").unwrap();
        assert_eq!(lisp.eval("(get (P. 7) :x 0)").unwrap(), "7");
        assert_eq!(lisp.eval("(get (P. 7) :zz 0)").unwrap(), "0");
        assert_eq!(lisp.eval("(get (hash-set 1 2) 3 :nope)").unwrap(), ":nope");
        assert_eq!(lisp.eval("(get (hash-set 1 2) 2 :nope)").unwrap(), "2");
    }

    #[test]
    fn test_bare_arities_are_unchanged_by_the_defaulted_ones() {
        // `dispatch_match` requires exact arity, so the two rows cannot
        // shadow each other. This is the regression guard for that.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(nth [1 2] 0)").unwrap(), "1");
        assert_eq!(lisp.eval("(first [1 2])").unwrap(), "1");
        assert_eq!(lisp.eval("(get {:a 1} :a)").unwrap(), "1");
        assert_eq!(lisp.eval("(char-at \"ab\" 1)").unwrap(), "\\b");
        // …and the bare misses trap (3b), which is what the defaulted arity
        // above exists to opt out of.
        assert!(lisp.eval("(nth [1 2] 9)").is_err());
        assert!(lisp.eval("(first [])").is_err());
    }

    // ============================================================================
    // Access operators trap — phase 3b of partial-operations-and-optional-types
    // ============================================================================

    /// The error a form leaves behind, or "" if it succeeded. Traps use the
    /// graceful contract (record + return nil + surface at the REPL boundary),
    /// so they arrive as an Err from `eval`, not a panic.
    fn err_of(lisp: &mut Tantalisp<'static>, src: &str) -> String {
        match lisp.eval(src) {
            Ok(v) => panic!("expected `{src}` to trap, got {v}"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn test_first_traps_on_an_empty_collection() {
        // §4.1's complaint about the old behaviour was "pinned by a comment
        // rather than a test". A trap is observable where a silently-wrong
        // nil is not — THAT is what makes the narrow type honest.
        let mut lisp = new_bare();
        assert!(err_of(&mut lisp, "(first [])").contains("first: empty collection"));
        assert!(err_of(&mut lisp, "(first (list))").contains("first: empty collection"));
        assert!(err_of(&mut lisp, "(first nil)").contains("first: empty collection"),
            "nil-punning does NOT survive on an access operator");
        assert!(err_of(&mut lisp, "(first {})").contains("first: empty collection"));
    }

    #[test]
    fn test_nth_traps_out_of_range_and_names_the_length() {
        let mut lisp = new_bare();
        let e = err_of(&mut lisp, "(nth [1 2] 5)");
        assert!(e.contains("nth: index 5 out of range"), "{e}");
        assert!(e.contains("length 2"), "the message names the length: {e}");
        assert!(err_of(&mut lisp, "(nth (list 1) 9)").contains("out of range"));
        assert!(err_of(&mut lisp, "(nth [1 2] -1)").contains("index -1 out of range"),
            "a negative index is out of range, not a huge unsigned one");
    }

    #[test]
    fn test_char_at_traps_past_the_end() {
        let mut lisp = new_bare();
        assert!(err_of(&mut lisp, "(char-at \"ab\" 9)").contains("char-at: byte offset 9"));
    }

    #[test]
    fn test_the_defaulted_arity_is_the_escape_hatch_from_the_trap() {
        // Trapping is only safe BECAUSE this exists — the pair is the point.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(first [] 0)").unwrap(), "0");
        assert_eq!(lisp.eval("(nth [1 2] 5 0)").unwrap(), "0");
        assert_eq!(lisp.eval("(char-at \"ab\" 9 nil)").unwrap(), "nil");
    }

    #[test]
    fn test_query_operators_still_answer_nil() {
        // The other half of §2's split: `get`/`seq` are QUERIES, a miss is a
        // normal outcome, and they report it in the value dimension. If this
        // ever starts trapping, the split has collapsed.
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(get {:a 1} :zz)").unwrap(), "nil");
        assert_eq!(lisp.eval("(get [1 2] 9)").unwrap(), "nil");
        // `seq` USED to be listed here as a query answering nil. It is total
        // now — the emptiness question moved to `empty?`, which answers a
        // Bool rather than encoding the answer in a widened return type.
        assert_eq!(lisp.eval("(seq [])").unwrap(), "()");
        assert_eq!(lisp.eval("(empty? [])").unwrap(), "true");
    }

    #[test]
    fn test_access_operators_declare_the_element_type_not_an_option() {
        // The §3.1 acceptance test, and the other half of phase 1's
        // `test_inferred_type_separates_the_lying_access_op_from_the_honest_query_op`
        // — same assertion, true for a different reason now.
        let mut lisp = new_bare();
        lisp.eval("(def v [1 2 3])").unwrap();
        assert_eq!(itype(&mut lisp, "(nth v 0)"), "Int^Boxed");
        assert_eq!(itype(&mut lisp, "(char-at \"a\" 0)"), "Char^Boxed",
            "was (? Char) — the one type the library confessed to in a comment");
        assert_eq!(itype(&mut lisp, "(get {:a 1} :a)"), "(Int | Nil)^Boxed",
            "…while the query operator keeps its union");
    }

    #[test]
    fn test_native_char_survives_an_indirect_call() {
        // Regression for a latent bug the traps made reachable: the arg array
        // for `runtime_specialize_and_call` boxed by LLVM VALUE KIND, and a
        // native Char is an i64 exactly like a native Int — so `(map f "ab")`
        // handed its lambda a TAG_INT 97, which then keyed specialization on
        // the wrong type. Found with `(inferred-type c)` inside the lambda.
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(map (fn [c] c) \"ab\")").unwrap(), "(\\a \\b)");
        assert_eq!(lisp.eval("(map (fn [c] (type c)) \"ab\")").unwrap(), "(:Char :Char)");
        // …and a function may now RETURN a native Char at all (compute_fn_signature
        // had no Char arm; nothing could return one before char-at narrowed).
        assert_eq!(lisp.eval("(take 2 \"hello\")").unwrap(), "(\\h \\e)");
    }

    #[test]
    fn test_nil_returning_accessors_opt_in_at_their_definition() {
        // Clojure-compatible: (second [1]) is nil, not an error. The prelude
        // says so with `first`'s defaulted arity, which is the escape hatch
        // working as designed — visible at the definition, not hidden in the
        // primitive.
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(second (list 1))").unwrap(), "nil");
        assert_eq!(lisp.eval("(second (list 1 2))").unwrap(), "2");
        assert_eq!(lisp.eval("(ffirst (list))").unwrap(), "nil");
        assert_eq!(lisp.eval("(fnext (list 1))").unwrap(), "nil");
        assert_eq!(lisp.eval("(last (list))").unwrap(), "nil");
    }

    /// Define `def_src`, call it via `call_src`, and report whether the
    /// newest-compiled function contains a `DirectCall` to itself.
    ///
    /// Newest-by-id rather than by shape: `cs.functions` is a HashMap, ids are
    /// handed out in compilation order, and user code compiles last.
    /// The user function's latest specialization recursed as a LOOP: no
    /// call to itself survives and a back-edge (a jump to a block no later
    /// in RPO) does. A direct self-call in tail position lowers exactly as
    /// `recur` does — that is what makes explicit recursion as fast as
    /// `loop`, whatever the types involved.
    fn self_recursion_is_a_loop(def_src: &str, call_src: &str) -> bool {
        use crate::ir::instructions::Instruction;
        use crate::ir::ir_types::BlockId;
        use std::collections::HashMap;
        let mut lisp = new_bare();
        lisp.eval(def_src).unwrap();
        lisp.eval(call_src).unwrap();

        let Backend::Jit { cs, .. } = &lisp.backend else { panic!("JIT expected") };
        let f = cs.functions.values().max_by_key(|f| f.id.0)
            .expect("the user function's specialization must exist");
        let calls_itself = f.blocks.iter().flat_map(|bb| bb.instructions.iter()).any(|i| matches!(i,
            Instruction::DirectCall { func, .. } if *func == f.id));
        let index: HashMap<BlockId, usize> = f.blocks.iter().enumerate().map(|(i, bb)| (bb.id, i)).collect();
        let has_back_edge = f.blocks.iter().enumerate()
            .any(|(i, bb)| bb.terminator.successors().iter().any(|s| index[s] <= i));
        !calls_itself && has_back_edge
    }

    // ---------------------------------------------------------------------
    // FFI step 3 — `defnative` declares; nothing calls yet
    // (proposals/ffi-implementation.md). Every test ends by evaluating an
    // ordinary form: a declaration error must never brick the session.
    // `strlen` is used throughout because it resolves through the global
    // symbol object on every unix without a `:lib`.
    // ---------------------------------------------------------------------

    #[test]
    fn defnative_declares_a_native_and_returns_nil() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(defnative strlen [s@CStr] Int)").unwrap(), "nil");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn defnative_of_a_missing_symbol_errors_at_the_declaration_and_the_session_survives() {
        // The JITDylib resolves lazily, so without the eager dlsym a typo
        // would compile, link, and fail at first materialization with a
        // message about the CALLER. The error must name the symbol.
        let mut lisp = new_bare();
        let err = lisp.eval("(defnative nope_xyz_123 [s@CStr] Int)").unwrap_err().to_string();
        assert!(err.contains("nope_xyz_123"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
        // and a corrected declaration is accepted afterwards
        assert_eq!(lisp.eval("(defnative strlen [s@CStr] Int)").unwrap(), "nil");
    }

    #[test]
    fn defnative_twice_in_one_namespace_is_idempotent_or_last_wins() {
        // Redeclaration is a REPL fact of life (and `import-native` twice):
        // identical is silent, a changed signature warns and wins.
        let mut lisp = new_bare();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        assert!(lisp.take_warnings().is_empty());
        assert_eq!(lisp.eval(r#"(strlen "abc")"#).unwrap(), "3");
        lisp.eval("(defnative strlen [s@CStr] I32)").unwrap();
        assert!(lisp.take_warnings().iter().any(|w| w.contains("strlen") && w.contains("signature")));
        assert_eq!(lisp.eval(r#"(strlen "abcd")"#).unwrap(), "4");
    }

    #[test]
    fn defnative_of_one_c_symbol_from_two_namespaces_is_fine() {
        // Two Lisp bindings, one C symbol, one address. The JIT-side
        // definition must be idempotent (`LLJit::ensure_absolute_symbol`);
        // a raw re-define would hit the dylib's duplicate-symbol error on the
        // second namespace's line — or on the NEXT line, if the definition
        // is deferred, which is worse.
        let mut lisp = new_bare();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        lisp.eval("(in-ns other)").unwrap();
        assert_eq!(lisp.eval("(defnative strlen [s@CStr] Int)").unwrap(), "nil");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn defnative_rejects_an_unannotated_param() {
        let mut lisp = new_bare();
        let err = lisp.eval("(defnative strlen [s] Int)").unwrap_err().to_string();
        assert!(err.contains("s@CType"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn defnative_malformed_forms_are_usage_errors_not_value_position_errors() {
        // Before the catch-all arm these fell through to `emit_call`, which
        // reported "Special form: 'defnative' cannot be used as value" —
        // true, and useless.
        let mut lisp = new_bare();
        for form in [
            "(defnative strlen)",
            "(defnative strlen [s@CStr])",
            "(defnative strlen [s@CStr] Int :lib)",
            r#"(defnative strlen [s@CStr] Int :lbi "m")"#,
            r#"(defnative "strlen" [s@CStr] Int)"#,
        ] {
            let err = lisp.eval(form).unwrap_err().to_string();
            assert!(err.contains("defnative: expected"), "{form} → {err}");
            assert!(!err.contains("cannot be used as value"), "{form} → {err}");
        }
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    #[cfg(unix)]
    fn defnative_with_a_missing_lib_reports_the_dlopen_reason() {
        let mut lisp = new_bare();
        let err = lisp.eval(r#"(defnative strlen [s@CStr] Int :lib "definitely_not_a_real_library")"#)
            .unwrap_err().to_string();
        assert!(err.contains("definitely_not_a_real_library"), "{err}");
        assert!(err.contains("dlopen failed"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn defnative_with_an_explicit_lib_resolves() {
        let mut lisp = new_bare();
        assert_eq!(
            lisp.eval(r#"(defnative strlen [s@CStr] Int :lib "/usr/lib/libSystem.B.dylib")"#).unwrap(),
            "nil");
    }

    #[test]
    fn a_native_call_returns_the_c_result() {
        let mut lisp = new_bare();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        lisp.eval("(defnative labs [n@Int] Int)").unwrap();
        lisp.eval("(defnative fabs [x@Float] Float)").unwrap();
        assert_eq!(lisp.eval(r#"(strlen "hello")"#).unwrap(), "5");
        assert_eq!(lisp.eval("(labs (- 0 5))").unwrap(), "5");
        assert_eq!(lisp.eval("(fabs (- 0.0 1.5))").unwrap(), "1.5");
        assert_eq!(lisp.eval(r#"(+ (strlen "ab") (strlen "cde"))"#).unwrap(), "5");
        lisp.eval(r#"(def n (strlen "hello"))"#).unwrap();
        assert_eq!(lisp.eval("(+ n 1)").unwrap(), "6");
        lisp.eval("(def f (fn [s] (strlen s)))").unwrap();
        assert_eq!(lisp.eval(r#"(f "abc")"#).unwrap(), "3");
    }

    #[test]
    fn a_native_call_with_the_wrong_arity_is_an_error() {
        let mut lisp = new_bare();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        let err = lisp.eval(r#"(strlen "a" "b")"#).unwrap_err().to_string();
        assert!(err.contains("strlen") && err.contains("1"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn defnative_shadows_a_protocol_method_per_namespace() {
        let mut lisp = new_bare();
        lisp.eval("(in-ns a)").unwrap();
        lisp.eval("(defprotocol Len (strlen [x]))").unwrap();
        lisp.eval("(extend-type String Len (strlen [s] 99))").unwrap();
        assert_eq!(lisp.eval(r#"(strlen "hi")"#).unwrap(), "99");
        lisp.eval("(in-ns b)").unwrap();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        assert!(lisp.take_warnings().is_empty());
        assert_eq!(lisp.eval(r#"(strlen "hi")"#).unwrap(), "2");
        assert_eq!(lisp.eval(r#"(a/strlen "hi")"#).unwrap(), "99");
        lisp.eval("(in-ns a)").unwrap();
        assert_eq!(lisp.eval(r#"(strlen "hi")"#).unwrap(), "99");
    }

    #[test]
    fn defnative_over_a_protocol_method_in_the_same_namespace_warns_and_wins() {
        let mut lisp = new_bare();
        lisp.eval("(defprotocol Len (strlen [x]))").unwrap();
        lisp.eval("(extend-type String Len (strlen [s] 99))").unwrap();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        let warnings = lisp.take_warnings();
        assert!(warnings.iter().any(|w| w.contains("strlen") && w.contains("Len")), "{warnings:?}");
        assert_eq!(lisp.eval(r#"(strlen "hi")"#).unwrap(), "2");
        assert_eq!(lisp.eval(r#"(satisfies? Len "hi")"#).unwrap(), "true");
    }

    #[test]
    fn defprotocol_over_a_native_in_the_same_namespace_warns_and_wins() {
        let mut lisp = new_bare();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        assert_eq!(lisp.eval(r#"(strlen "hi")"#).unwrap(), "2");
        lisp.eval("(defprotocol Len (strlen [x]))").unwrap();
        let warnings = lisp.take_warnings();
        assert!(warnings.iter().any(|w| w.contains("strlen") && w.contains("native")), "{warnings:?}");
        lisp.eval("(extend-type String Len (strlen [s] 99))").unwrap();
        assert_eq!(lisp.eval(r#"(strlen "hi")"#).unwrap(), "99");
    }

    #[test]
    fn a_native_call_promotes_an_int_into_a_float_slot() {
        let mut lisp = new_bare();
        lisp.eval("(defnative cos [x@F64] F64)").unwrap();
        assert_eq!(lisp.eval("(cos 0)").unwrap(), "1.0");
        assert_eq!(itype(&mut lisp, "(cos 0.0)"), "Float^Native");
    }

    #[test]
    fn a_wrapper_narrowed_by_backward_inference_still_promotes() {
        let mut lisp = new_bare();
        lisp.eval("(defnative cos [x@F64] F64)").unwrap();
        lisp.eval("(def my-cos (fn [x] (cos x)))").unwrap();
        assert_eq!(lisp.eval("(my-cos 0)").unwrap(), "1.0");
        assert_eq!(lisp.eval("(my-cos 0.0)").unwrap(), "1.0");
    }

    #[test]
    fn a_native_call_rejects_a_static_type_mismatch_and_the_session_survives() {
        let mut lisp = new_bare();
        lisp.eval("(defnative cos [x@F64] F64)").unwrap();
        lisp.eval("(defnative labs [n@Int] Int)").unwrap();
        let err = lisp.eval(r#"(cos "x")"#).unwrap_err().to_string();
        assert!(err.contains("cos") && err.contains("(x)") && err.contains("String"), "{err}");
        let err = lisp.eval("(labs 1.5)").unwrap_err().to_string();
        assert!(err.contains("labs") && err.contains("(n)") && err.contains("Float"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn a_native_call_checks_the_tag_of_a_dynamic_argument() {
        let mut lisp = new_bare();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        lisp.eval("(defnative labs [n@Int] Int)").unwrap();
        lisp.eval(r#"(def xs (list 42 "abc"))"#).unwrap();
        let err = lisp.eval("(strlen (first xs))").unwrap_err().to_string();
        assert!(err.contains("type assertion"), "{err}");
        let err = lisp.eval("(labs (first (rest xs)))").unwrap_err().to_string();
        assert!(err.contains("type assertion"), "{err}");
        assert_eq!(lisp.eval("(strlen (first (rest xs)))").unwrap(), "3");
        assert_eq!(lisp.eval("(labs (first xs))").unwrap(), "42");
    }

    #[test]
    fn a_union_with_a_promotable_member_into_a_float_slot_is_rejected_statically() {
        let mut lisp = new_bare();
        lisp.eval("(defnative cos [x@F64] F64)").unwrap();
        lisp.eval(r#"(def xs (list 0 "a"))"#).unwrap();
        let err = lisp.eval("(cos (first xs))").unwrap_err().to_string();
        assert!(err.contains("(Int | String)"), "{err}");
    }

    #[test]
    fn a_native_call_converts_narrow_int_widths_at_the_boundary() {
        let mut lisp = new_bare();
        lisp.eval("(defnative atoi [s@CStr] I32)").unwrap();
        lisp.eval("(defnative toupper [c@I32] I32)").unwrap();
        assert_eq!(lisp.eval(r#"(atoi "-42")"#).unwrap(), "-42");
        assert_eq!(lisp.eval("(toupper 97)").unwrap(), "65");
    }

    #[test]
    fn a_native_call_converts_f32_at_the_boundary() {
        let mut lisp = new_bare();
        lisp.eval("(defnative fabsf [x@F32] F32)").unwrap();
        assert_eq!(lisp.eval("(fabsf (- 0.0 2.5))").unwrap(), "2.5");
    }

    #[test]
    fn a_native_call_unboxes_a_boxed_global_argument() {
        let mut lisp = new_bare();
        lisp.eval("(defnative labs [n@Int] Int)").unwrap();
        lisp.eval("(def n (- 0 7))").unwrap();
        assert_eq!(lisp.eval("(labs n)").unwrap(), "7");
    }

    #[test]
    fn a_native_call_through_a_hof_specializes_at_runtime() {
        let mut lisp = new_lisp();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        assert_eq!(lisp.eval(r#"(map (fn [s] (strlen s)) (list "a" "bb" "ccc"))"#).unwrap(), "(1 2 3)");
    }

    #[test]
    fn a_native_in_value_position_is_eta_expanded() {
        let mut lisp = new_lisp();
        lisp.eval("(defnative strlen [s@CStr] Int)").unwrap();
        assert_eq!(lisp.eval(r#"(map strlen (list "a" "bb" "ccc"))"#).unwrap(), "(1 2 3)");
        lisp.eval("(defnative labs [n@Int] Int)").unwrap();
        assert_eq!(lisp.eval("(reduce (fn [a b] (+ a b)) 0 (map labs (list -1 -2 3)))").unwrap(), "6");
        lisp.eval("(defnative getenv [n@CStr] CStr)").unwrap();
        assert_eq!(lisp.eval(r#"(count (map getenv (list "HOME")))"#).unwrap(), "1");
    }

    #[test]
    fn an_undefined_variable_is_named_not_numbered() {
        let mut lisp = new_bare();
        let err = lisp.eval("(+ 1 no-such-name)").unwrap_err().to_string();
        assert!(err.contains("no-such-name"), "{err}");
        assert!(!err.contains("SymbolId"), "{err}");
    }

    #[test]
    fn a_void_native_returns_nil() {
        let mut lisp = new_bare();
        lisp.eval("(defnative puts [s@CStr] Void)").unwrap();
        assert_eq!(lisp.eval(r#"(puts "x")"#).unwrap(), "nil");
        assert_eq!(itype(&mut lisp, r#"(puts "x")"#), "Nil^Boxed");
    }

    #[test]
    fn a_cstr_return_is_copied_and_null_is_nil() {
        let mut lisp = new_bare();
        lisp.eval("(defnative strchr [s@CStr c@I32] CStr)").unwrap();
        assert_eq!(lisp.eval(r#"(strchr "hello" 108)"#).unwrap(), "llo");
        assert_eq!(lisp.eval(r#"(strchr "hello" 122)"#).unwrap(), "nil");
        assert_eq!(itype(&mut lisp, r#"(strchr "hello" 108)"#), "String^Boxed");
        lisp.eval(r#"(def tail (strchr "hello" 108))"#).unwrap();
        assert_eq!(lisp.eval("(count tail)").unwrap(), "3");
    }

    #[test]
    fn passing_a_non_pointer_to_a_ptr_slot_is_a_compile_error() {
        // `meet(Int, CPtr)` is Bottom by fallthrough — nobody wrote that arm,
        // so this pins that the lattice gives `(free 42)` a COMPILE error.
        let mut lisp = new_bare();
        lisp.eval("(defnative free [p@Ptr] Void)").unwrap();
        let err = lisp.eval("(free 42)").unwrap_err().to_string();
        assert!(err.contains("free") && err.contains("(p)") && err.contains("Int"), "{err}");
        let err = lisp.eval(r#"(free "x")"#).unwrap_err().to_string();
        assert!(err.contains("String"), "{err}");
        let err = lisp.eval("(free nil)").unwrap_err().to_string();
        assert!(err.contains("Nil"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn a_ptr_return_projects_to_cptr() {
        let mut lisp = new_bare();
        lisp.eval("(defnative malloc [n@USize] Ptr)").unwrap();
        assert_eq!(itype(&mut lisp, "(malloc 8)"), "CPtr^Boxed");
    }

    #[test]
    fn a_null_pointer_is_falsy_but_not_nil() {
        let mut lisp = new_lisp();
        lisp.eval("(defnative malloc [n@USize] Ptr)").unwrap();
        lisp.eval("(defnative free [p@Ptr] Void)").unwrap();
        lisp.eval("(defnative getenv [n@CStr] Ptr)").unwrap();
        lisp.eval("(def live (malloc 8))").unwrap();
        lisp.eval(r#"(def dead (getenv "TANTALISP_NO_SUCH_VAR"))"#).unwrap();
        assert!(lisp.eval("live").unwrap().starts_with("#<ptr 0x"), "prints as an address");
        assert_eq!(lisp.eval("dead").unwrap(), "#<ptr 0x0>");
        assert_eq!(lisp.eval("(type live)").unwrap(), ":Ptr");
        // The quartet: NULL is falsy, as in C, but it is not nil.
        assert_eq!(lisp.eval("(if live 1 2)").unwrap(), "1");
        assert_eq!(lisp.eval("(if dead 1 2)").unwrap(), "2");
        assert_eq!(lisp.eval("(null? dead)").unwrap(), "true");
        assert_eq!(lisp.eval("(null? live)").unwrap(), "false");
        assert_eq!(lisp.eval("(nil? dead)").unwrap(), "false");
        // Coherence: the same NULL held in an Any-typed position is falsy too.
        lisp.eval("(def xs (list dead live))").unwrap();
        assert_eq!(lisp.eval("(if (first xs) 1 2)").unwrap(), "2");
        assert_eq!(lisp.eval("(if (first (rest xs)) 1 2)").unwrap(), "1");
        assert_eq!(lisp.eval("(= live (first (rest xs)))").unwrap(), "true");
        assert_eq!(lisp.eval("(= live dead)").unwrap(), "false");
        // A pointer through a HOF specializes as CPtr, not Any.
        assert_eq!(lisp.eval("(map (fn [p] (null? p)) xs)").unwrap(), "(true false)");
        // No primop checks its operand statically (the `(keys [1 2])` row);
        // the tag guard makes it a graceful runtime error, not a segfault.
        let err = lisp.eval("(null? 42)").unwrap_err().to_string();
        assert!(err.contains("type assertion"), "{err}");
        assert_eq!(lisp.eval("(free live)").unwrap(), "nil");
    }

    #[test]
    fn a_void_native_in_condition_position_is_statically_false() {
        let mut lisp = new_bare();
        lisp.eval("(defnative puts [s@CStr] Void)").unwrap();
        assert_eq!(lisp.eval(r#"(if (puts "x") 1 2)"#).unwrap(), "2");
        assert_eq!(lisp.eval(r#"(let [r (puts "x")] (if r 1 2))"#).unwrap(), "2");
    }

    #[test]
    fn a_recursive_fn_calling_a_native_runs_end_to_end() {
        let mut lisp = new_bare();
        lisp.eval("(defnative fabs [x@F64] F64)").unwrap();
        lisp.eval("(defnative labs [n@I64] I64)").unwrap();
        lisp.eval("(def iterf (fn [x n] (if (= n 0) x (iterf (fabs x) (- n 1)))))").unwrap();
        assert_eq!(lisp.eval("(iterf (- 0.0 1.5) 3)").unwrap(), "1.5");
        lisp.eval("(def iteri (fn [x n] (if (= n 0) x (iteri (labs x) (- n 1)))))").unwrap();
        assert_eq!(lisp.eval("(iteri (- 0 5) 3)").unwrap(), "5");
        // An Any-typed arg specializes AT RUNTIME on its tag; the wrong tag
        // fails the clone's static check, and THAT error must surface — not
        // the generic "no function found for function_id=N".
        lisp.eval(r#"(def xs (list "no" 9))"#).unwrap();
        assert_eq!(lisp.eval("(iteri (first (rest xs)) 1)").unwrap(), "9");
        let err = lisp.eval("(iteri (first xs) 1)").unwrap_err().to_string();
        assert!(err.contains("labs") && err.contains("String"), "{err}");
        // The same check at build time, on a concrete wrong arg.
        let err = lisp.eval(r#"(iteri "no" 1)"#).unwrap_err().to_string();
        assert!(err.contains("labs") && err.contains("String"), "{err}");
        assert_eq!(lisp.eval("(iteri (- 0 7) 1)").unwrap(), "7");
    }

    #[test]
    fn an_unannotated_param_narrows_to_the_native_slot_type() {
        let mut lisp = new_bare();
        lisp.eval("(defnative cos [x@F64] F64)").unwrap();
        lisp.eval("(def deg (fn [x] (* (cos x) 57.3)))").unwrap();
        assert_eq!(lisp.eval("(first (get (fn-type deg) :implied-params))").unwrap(), "Float");
        assert_eq!(lisp.eval("(count (get (fn-type deg) :specializations))").unwrap(), "0");
        assert_eq!(lisp.eval("(deg 0.0)").unwrap(), "57.3");
        lisp.eval("(def s (first (get (fn-type deg) :specializations)))").unwrap();
        assert_eq!(lisp.eval("(get (first (get s :params)) :type)").unwrap(), "Float");
        assert_eq!(lisp.eval("(get (first (get s :params)) :rep)").unwrap(), ":Native");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn native_load_makes_a_library_searchable_without_lib() {
        let mut lisp = new_bare();
        // Control: libbz2 is not in the process image, so the bare name misses…
        // (this is the ONLY test that loads bz2 — on macOS a shared-cache
        // dylib stays process-visible once any test has loaded it, and the
        // import-native tests own sqlite)
        let err = lisp.eval("(defnative BZ2_bzlibVersion [] CStr)").unwrap_err().to_string();
        assert!(err.contains("BZ2_bzlibVersion") && err.contains("not found"), "{err}");
        // …until the library is loaded — then no :lib is needed.
        assert_eq!(lisp.eval(r#"(native-load "bz2")"#).unwrap(), "nil");
        lisp.eval("(defnative BZ2_bzlibVersion [] CStr)").unwrap();
        assert!(lisp.eval("(BZ2_bzlibVersion)").unwrap().starts_with("1."));
        // Loading again is idempotent, and a bogus name lists every candidate.
        assert_eq!(lisp.eval(r#"(native-load "bz2")"#).unwrap(), "nil");
        let err = lisp.eval(r#"(native-load "no-such-lib-xyz")"#).unwrap_err().to_string();
        assert!(err.contains("libno-such-lib-xyz.dylib") && err.contains("no-such-lib-xyz:"), "{err}");
        let err = lisp.eval("(native-load)").unwrap_err().to_string();
        assert!(err.contains("native-load: expected"), "{err}");
        let err = lisp.eval("native-load").unwrap_err().to_string();
        assert!(err.contains("cannot be used as value"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn ptr_deref_reads_an_out_parameter_back() {
        let mut lisp = new_bare();
        lisp.eval("(defnative malloc [n@USize] Ptr)").unwrap();
        lisp.eval("(defnative free [p@Ptr] Void)").unwrap();
        lisp.eval(r#"(native-load "sqlite3")"#).unwrap();
        lisp.eval("(defnative sqlite3_open [filename@CStr ppDb@Ptr] I32)").unwrap();
        lisp.eval("(defnative sqlite3_close [db@Ptr] I32)").unwrap();
        lisp.eval("(def cell (malloc 8))").unwrap();
        assert_eq!(lisp.eval(r#"(sqlite3_open ":memory:" cell)"#).unwrap(), "0");
        lisp.eval("(def db (ptr-deref cell Ptr))").unwrap();
        assert_eq!(lisp.eval("(null? db)").unwrap(), "false");
        assert_eq!(itype(&mut lisp, "(ptr-deref cell Ptr)"), "CPtr^Boxed");
        assert_eq!(lisp.eval("(sqlite3_close db)").unwrap(), "0");
        assert_eq!(lisp.eval("(free cell)").unwrap(), "nil");
    }

    #[test]
    fn ptr_set_and_ptr_deref_round_trip_scalars() {
        let mut lisp = new_bare();
        lisp.eval("(defnative malloc [n@USize] Ptr)").unwrap();
        lisp.eval("(def buf (malloc 16))").unwrap();
        assert_eq!(lisp.eval("(ptr-set! buf I32 (- 0 7))").unwrap(), "nil");
        assert_eq!(lisp.eval("(ptr-deref buf I32)").unwrap(), "-7");
        assert_eq!(itype(&mut lisp, "(ptr-deref buf I32)"), "Int^Native");
        lisp.eval("(ptr-set! (ptr+ buf 8) F64 2.5)").unwrap();
        assert_eq!(lisp.eval("(ptr-deref (ptr+ buf 8) F64)").unwrap(), "2.5");
        // An Int promotes into a float slot, as it does at a native call.
        lisp.eval("(ptr-set! (ptr+ buf 8) F64 3)").unwrap();
        assert_eq!(lisp.eval("(= (ptr-deref (ptr+ buf 8) F64) 3.0)").unwrap(), "true");
        // Narrow widths truncate on store and extend by signedness on load.
        lisp.eval("(ptr-set! buf U8 200)").unwrap();
        assert_eq!(lisp.eval("(ptr-deref buf U8)").unwrap(), "200");
        assert_eq!(lisp.eval("(ptr-deref buf I8)").unwrap(), "-56");
        assert_eq!(lisp.eval("(= (ptr+ buf 8) (ptr+ (ptr+ buf 4) 4))").unwrap(), "true");
        assert_eq!(itype(&mut lisp, "(ptr+ buf 8)"), "CPtr^Boxed");
        // A CStr store copies the bytes into C memory: the temporary Lisp
        // string is released after the form, and the read must still work.
        lisp.eval(r#"(ptr-set! buf CStr (str "se" "ven"))"#).unwrap();
        lisp.eval("(def junk (str \"abc\" \"def\"))").unwrap();
        assert_eq!(lisp.eval("(ptr-deref buf CStr)").unwrap(), "seven");
    }

    #[test]
    fn ptr_access_traps_on_null_and_rejects_a_non_pointer_statically() {
        let mut lisp = new_bare();
        lisp.eval("(defnative getenv [n@CStr] Ptr)").unwrap();
        lisp.eval(r#"(def dead (getenv "TANTALISP_NO_SUCH_VAR"))"#).unwrap();
        let err = lisp.eval("(ptr-deref dead I32)").unwrap_err().to_string();
        assert!(err.contains("ptr-deref") && err.contains("NULL"), "{err}");
        let err = lisp.eval("(ptr-set! dead I32 1)").unwrap_err().to_string();
        assert!(err.contains("ptr-set!") && err.contains("NULL"), "{err}");
        let err = lisp.eval("(ptr-deref 42 I32)").unwrap_err().to_string();
        assert!(err.contains("Ptr") && err.contains("Int"), "{err}");
        let err = lisp.eval(r#"(ptr-set! dead I32 "x")"#).unwrap_err().to_string();
        assert!(err.contains("String"), "{err}");
        let err = lisp.eval("(ptr-deref dead Void)").unwrap_err().to_string();
        assert!(err.contains("Void"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn defnativestruct_registers_a_nominal_pointer_type() {
        let mut lisp = new_bare();
        // Like deftype, the form evaluates to the constructor it binds.
        assert_eq!(lisp.eval("(defnativestruct Point [x@F64 y@F64])").unwrap(), "#<lambda>");
        assert_eq!(lisp.eval("(defnativestruct Other [n@I32])").unwrap(), "#<lambda>");
        assert_eq!(lisp.eval("(defnativestruct Opaque)").unwrap(), "nil");
        // The Lisp-side name is the POINTER type, usable in any annotation.
        lisp.eval("(def id (fn [p@Point] p))").unwrap();
        assert_eq!(itype(&mut lisp, "(id NULL)"), "(Ptr Point)^Boxed");
        // C's rules: a void* narrows to Point* by declaration…
        assert_eq!(lisp.eval("(null? (id NULL))").unwrap(), "true");
        // …a Point* is not an Other*, and never an Int.
        lisp.eval("(def other (fn [o@Other] o))").unwrap();
        let err = lisp.eval("(other (id NULL))").unwrap_err().to_string();
        assert!(err.contains("Point") && err.contains("Other"), "{err}");
        let err = lisp.eval("(id 42)").unwrap_err().to_string();
        assert!(err.contains("Point") && err.contains("Int"), "{err}");
        // …and a Point* IS a void* where one is declared (free(NULL) is a no-op).
        lisp.eval("(defnative free [p@Ptr] Void)").unwrap();
        assert_eq!(lisp.eval("(free (id NULL))").unwrap(), "nil");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn defnativestruct_opaque_handle_types_a_native_signature() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct sqlite3)").unwrap();
        lisp.eval("(defnative malloc [n@USize] Ptr)").unwrap();
        lisp.eval("(defnative free [p@Ptr] Void)").unwrap();
        lisp.eval(r#"(native-load "sqlite3")"#).unwrap();
        lisp.eval("(defnative sqlite3_open [filename@CStr ppDb@Ptr] I32)").unwrap();
        lisp.eval("(defnative sqlite3_close [db@(Ptr sqlite3)] I32)").unwrap();
        lisp.eval("(def cell (malloc 8))").unwrap();
        assert_eq!(lisp.eval(r#"(sqlite3_open ":memory:" cell)"#).unwrap(), "0");
        // The out-param cell holds a sqlite3*: read it back typed.
        assert_eq!(itype(&mut lisp, "(ptr-deref cell (Ptr sqlite3))"), "(Ptr sqlite3)^Boxed");
        assert_eq!(lisp.eval("(type (ptr-deref cell (Ptr sqlite3)))").unwrap(), ":sqlite3");
        assert_eq!(lisp.eval("(sqlite3_close (ptr-deref cell (Ptr sqlite3)))").unwrap(), "0");
        // A struct pointer is a void* where the native declares Ptr.
        lisp.eval("(ptr-set! cell Ptr (malloc 8))").unwrap();
        assert_eq!(lisp.eval("(free (ptr-deref cell (Ptr sqlite3)))").unwrap(), "nil");
        assert_eq!(lisp.eval("(free cell)").unwrap(), "nil");
        // A void* is accepted by a typed parameter (C's implicit conversion).
        lisp.eval("(defnative sqlite3_libversion_number [] I32)").unwrap();
        lisp.eval("(def db2 (malloc 8))").unwrap();
        assert_eq!(lisp.eval(r#"(sqlite3_open ":memory:" db2)"#).unwrap(), "0");
        assert_eq!(lisp.eval("(sqlite3_close (ptr-deref db2 Ptr))").unwrap(), "0");
    }

    #[test]
    fn defnativestruct_rejects_what_it_cannot_lay_out() {
        let mut lisp = new_bare();
        let err = lisp.eval("(defnativestruct P [x@Void])").unwrap_err().to_string();
        assert!(err.contains("'x'") && err.contains("Void"), "{err}");
        let err = lisp.eval("(defnativestruct P [x@F64 x@F64])").unwrap_err().to_string();
        assert!(err.contains("duplicate") && err.contains("'x'"), "{err}");
        let err = lisp.eval("(defnativestruct P [x@Widget])").unwrap_err().to_string();
        assert!(err.contains("Widget"), "{err}");
        let err = lisp.eval("(defnativestruct P [x])").unwrap_err().to_string();
        assert!(err.contains("'x'") && err.contains("x@CType"), "{err}");
        let err = lisp.eval("(defnativestruct P x)").unwrap_err().to_string();
        assert!(err.contains("defnativestruct"), "{err}");
        // A field of a Lisp-only type is not C memory.
        let err = lisp.eval("(defnativestruct P [xs@(list Int)])").unwrap_err().to_string();
        assert!(err.contains("CType"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[repr(C)] pub struct TlColor { r: u8, g: u8, b: u8, a: u8 }
    #[repr(C)] pub struct TlVec2 { x: f32, y: f32 }
    #[repr(C)] pub struct TlRect { x: f32, y: f32, w: f32, h: f32 }
    #[repr(C)] pub struct TlTex { id: u32, w: i32, h: i32, mipmaps: i32, format: i32 }

    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_color_code(c: TlColor) -> i32 {
        c.r as i32 + 2 * c.g as i32 + 3 * c.b as i32 + 4 * c.a as i32
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_vec2_dot(a: TlVec2, b: TlVec2) -> f32 { a.x * b.x + a.y * b.y }
    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_rect_score(scale: f32, r: TlRect, bias: i32) -> f32 {
        scale * (r.x + 2.0 * r.y + 3.0 * r.w + 4.0 * r.h) + bias as f32
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_tex_code(t: TlTex) -> i64 {
        t.id as i64 + 10 * t.w as i64 + 100 * t.h as i64 + 1000 * t.mipmaps as i64 + 10000 * t.format as i64
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_vec2_make(x: f32, y: f32) -> TlVec2 { TlVec2 { x, y } }
    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_rect_grow(r: TlRect, d: f32) -> TlRect {
        TlRect { x: r.x - d, y: r.y - d, w: r.w + 2.0 * d, h: r.h + 2.0 * d }
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_tex_make(id: u32) -> TlTex { TlTex { id, w: 2, h: 3, mipmaps: 4, format: 5 } }
    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_color_invert(c: TlColor) -> TlColor {
        TlColor { r: 255 - c.r, g: 255 - c.g, b: 255 - c.b, a: c.a }
    }

    #[repr(C)] pub struct TlArr { id: i32, params: [f32; 4], flag: u8 }

    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_arr_make(id: i32) -> TlArr { TlArr { id, params: [1.5, 2.5, 3.5, 4.5], flag: 7 } }
    #[unsafe(no_mangle)]
    pub extern "C" fn tl_test_arr_sum(a: TlArr) -> f32 { a.id as f32 + a.params.iter().sum::<f32>() + a.flag as f32 }

    struct Fixtures(#[allow(dead_code)] [*const (); 10]);
    unsafe impl Sync for Fixtures {}
    #[used]
    static BY_VALUE_FIXTURES: Fixtures = Fixtures([
        tl_test_color_code as *const (), tl_test_vec2_dot as *const (), tl_test_rect_score as *const (),
        tl_test_tex_code as *const (), tl_test_vec2_make as *const (), tl_test_rect_grow as *const (),
        tl_test_tex_make as *const (), tl_test_color_invert as *const (),
        tl_test_arr_make as *const (), tl_test_arr_sum as *const (),
    ]);

    fn new_by_value_lisp() -> Tantalisp<'static> {
        let mut lisp = new_bare();
        for form in [
            "(defnativestruct Color [r@U8 g@U8 b@U8 a@U8])",
            "(defnativestruct Vector2 [x@F32 y@F32])",
            "(defnativestruct Rectangle [x@F32 y@F32 width@F32 height@F32])",
            "(defnativestruct Texture [id@U32 width@I32 height@I32 mipmaps@I32 format@I32])",
        ] {
            lisp.eval(form).unwrap();
        }
        lisp
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_struct_passes_by_value_in_every_abi_class() {
        let mut lisp = new_by_value_lisp();
        lisp.eval("(defnative tl_test_color_code [c@Color] I32)").unwrap();
        assert_eq!(lisp.eval("(tl_test_color_code (Color. 1 2 3 4))").unwrap(), "30");
        lisp.eval("(defnative tl_test_vec2_dot [a@Vector2 b@Vector2] F32)").unwrap();
        assert_eq!(lisp.eval("(tl_test_vec2_dot (Vector2. 1.5 2) (Vector2. 4 0.25))").unwrap(), "6.5");
        lisp.eval("(defnative tl_test_rect_score [scale@F32 r@Rectangle bias@I32] F32)").unwrap();
        assert_eq!(lisp.eval("(tl_test_rect_score 2 (Rectangle. 1 2 3 4) 7)").unwrap(), "67.0");
        lisp.eval("(defnative tl_test_tex_code [t@Texture] I64)").unwrap();
        assert_eq!(lisp.eval("(tl_test_tex_code (Texture. 1 2 3 4 5))").unwrap(), "54321");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_struct_returns_by_value_into_a_fresh_handle() {
        let mut lisp = new_by_value_lisp();
        lisp.eval("(defnative tl_test_vec2_make [x@F32 y@F32] Vector2)").unwrap();
        lisp.eval("(def v (tl_test_vec2_make 3 4))").unwrap();
        assert_eq!(lisp.eval("(type v)").unwrap(), ":Vector2");
        assert_eq!(lisp.eval("(.y v)").unwrap(), "4.0");
        assert_eq!(itype(&mut lisp, "(tl_test_vec2_make 3 4)"), "(Ptr Vector2)^Boxed");
        lisp.eval("(defnative tl_test_rect_grow [r@Rectangle d@F32] Rectangle)").unwrap();
        lisp.eval("(def r (tl_test_rect_grow (Rectangle. 1 2 3 4) 0.5))").unwrap();
        assert_eq!(lisp.eval("(.x r)").unwrap(), "0.5");
        assert_eq!(lisp.eval("(.height r)").unwrap(), "5.0");
        lisp.eval("(defnative tl_test_tex_make [id@U32] Texture)").unwrap();
        assert_eq!(lisp.eval("(.id (tl_test_tex_make 9))").unwrap(), "9");
        assert_eq!(lisp.eval("(.format (tl_test_tex_make 9))").unwrap(), "5");
        lisp.eval("(defnative tl_test_color_invert [c@Color] Color)").unwrap();
        assert_eq!(lisp.eval("(.g (tl_test_color_invert (Color. 0 10 200 255)))").unwrap(), "245");
        lisp.eval("(defnative tl_test_vec2_dot [a@Vector2 b@Vector2] F32)").unwrap();
        assert_eq!(lisp.eval("(tl_test_vec2_dot (tl_test_vec2_make 1 2) (tl_test_vec2_make 3 4))").unwrap(), "11.0");
    }

    #[test]
    fn libc_div_returns_its_struct_by_value() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct div_t [quot@I32 rem@I32])").unwrap();
        lisp.eval("(defnative div [n@I32 d@I32] div_t)").unwrap();
        assert_eq!(lisp.eval("(.quot (div 17 5))").unwrap(), "3");
        assert_eq!(lisp.eval("(.rem (div 17 5))").unwrap(), "2");
        lisp.eval("(defnativestruct ldiv_t [quot@I64 rem@I64])").unwrap();
        lisp.eval("(defnative ldiv [n@I64 d@I64] ldiv_t)").unwrap();
        assert_eq!(lisp.eval("(.quot (ldiv 100000000000 7))").unwrap(), "14285714285");
        assert_eq!(lisp.eval("(.rem (ldiv 100000000000 7))").unwrap(), "5");
    }

    #[test]
    fn a_self_recursive_loop_through_a_by_value_native_does_not_grow_the_stack() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct div_t [quot@I32 rem@I32])").unwrap();
        lisp.eval("(defnative div [n@I32 d@I32] div_t)").unwrap();
        lisp.eval("(def spin (fn [n acc] (if (> n 0) (spin (- n 1) (+ acc (.rem (div n 7)))) acc)))").unwrap();
        assert_eq!(lisp.eval("(spin 200000 0)").unwrap(), "599997");
    }

    #[test]
    fn a_loop_building_a_literal_each_iteration_does_not_grow_the_stack() {
        let mut lisp = new_bare();
        lisp.eval("(def spin (fn [n acc] (if (> n 0) (spin (- n 1) (+ acc (count [n n]))) acc)))").unwrap();
        assert_eq!(lisp.eval("(spin 200000 0)").unwrap(), "400000");
        assert_eq!(lisp.eval("(loop [n 200000 acc 0] (if (> n 0) (recur (- n 1) (+ acc (count {:a n}))) acc))").unwrap(), "200000");
    }

    /// A struct constructor's ORIGINAL declares a float field's param as
    /// `Numeric` so Int and Float callers both fit — and that param must be
    /// BOXED: there is no native "Int or Float", and with the canonical
    /// (native) rep every call that could not specialize (`(.width tex)` on
    /// an `Any` texture, in the Wolf3D sample's `blit`) failed with "illegal
    /// unboxed coercion Int → Numeric". The float-slot store promotes on the
    /// runtime tag, so both flavors land in the field.
    #[test]
    fn a_struct_constructor_called_with_unknown_args_promotes_on_the_tag() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct Rect [x@F32 y@F32 w@F32 h@F32])").unwrap();
        lisp.eval("(def xs (list 3 4))").unwrap();
        lisp.eval("(def ys (list 2.5 4))").unwrap();
        lisp.eval("(def mk (fn [a] (Rect. 0 0 (first a) (first a))))").unwrap();
        // Erase mk's identity so the call is dynamic and `(first a)` is Any:
        // the constructor is then reached through its original.
        lisp.eval("(def g (first (list mk)))").unwrap();
        assert_eq!(lisp.eval("(let [r@Rect (g xs)] (.w r))").unwrap(), "3.0");
        assert_eq!(lisp.eval("(let [r@Rect (g ys)] (.w r))").unwrap(), "2.5");
        assert_eq!(lisp.eval("(.x (Rect. 1 2 3.5 4))").unwrap(), "1.0");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_by_value_native_checks_its_struct_and_works_as_a_value() {
        let mut lisp = new_by_value_lisp();
        lisp.eval("(defnative tl_test_color_code [c@Color] I32)").unwrap();
        assert_eq!(lisp.eval("((fn [f c] (f c)) tl_test_color_code (Color. 1 1 1 1))").unwrap(), "10");
        let err = lisp.eval("(tl_test_color_code (Vector2. 1 2))").unwrap_err().to_string();
        assert!(err.contains("Color") && err.contains("Vector2"), "{err}");
        let err = lisp.eval("(tl_test_color_code NULL)").unwrap_err().to_string();
        assert!(err.contains("NULL pointer"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");

        lisp.eval("(defnativestruct sqlite3)").unwrap();
        let err = lisp.eval("(defnative sqlite3_close [db@sqlite3] I32)").unwrap_err().to_string();
        assert!(err.contains("opaque") && err.contains("(Ptr sqlite3)"), "{err}");
        lisp.eval("(defnative free [v@(Ptr Vector2)] Void)").unwrap();
        lisp.eval("(defnativestruct Camera2D [offset@Vector2 target@Vector2 rotation@F32 zoom@F32])").unwrap();
        lisp.eval("(def f (fn [c@Camera2D] c))").unwrap();
        assert_eq!(itype(&mut lisp, "(f NULL)"), "(Ptr Camera2D)^Boxed");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_struct_with_an_array_field_lays_out_and_crosses_by_value() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct Arr [id@I32 params@(Array F32 4) flag@U8])").unwrap();
        lisp.eval("(defnative tl_test_arr_make [id@I32] Arr)").unwrap();
        lisp.eval("(defnative tl_test_arr_sum [a@Arr] F32)").unwrap();
        lisp.eval("(def a (tl_test_arr_make 10))").unwrap();
        assert_eq!(lisp.eval("(.id a)").unwrap(), "10");
        assert_eq!(lisp.eval("(.flag a)").unwrap(), "7");
        assert_eq!(lisp.eval("(tl_test_arr_sum a)").unwrap(), "29.0");
        let err = lisp.eval("(.params a)").unwrap_err().to_string();
        assert!(err.contains("params") && err.contains("array"), "{err}");
        let err = lisp.eval("(set! (.params a) 1)").unwrap_err().to_string();
        assert!(err.contains("params") && err.contains("array"), "{err}");
        assert!(lisp.eval("(Arr. 1 2 3)").is_err());
        let err = lisp.eval("(defnative free [xs@(Array F32 4)] Void)").unwrap_err().to_string();
        assert!(err.contains("decays"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn a_struct_constructor_lays_fields_out_in_c_memory() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct Point [x@F64 y@F64])").unwrap();
        lisp.eval("(def p (Point. 1.5 2.5))").unwrap();
        assert_eq!(itype(&mut lisp, "(Point. 1 2)"), "(Ptr Point)^Boxed");
        let shown = lisp.eval("p").unwrap();
        assert!(shown.starts_with("#<Point 0x"), "{shown}");
        assert_eq!(lisp.eval("(type p)").unwrap(), ":Point");
        assert_eq!(lisp.eval("(null? p)").unwrap(), "false");
        // The layout, observed through the raw pointer ops.
        assert_eq!(lisp.eval("(ptr-deref p F64)").unwrap(), "1.5");
        assert_eq!(lisp.eval("(ptr-deref (ptr+ p 8) F64)").unwrap(), "2.5");
        // An Int promotes into a float field, as at a native call.
        assert_eq!(lisp.eval("(= (ptr-deref (Point. 3 4) F64) 3.0)").unwrap(), "true");
        // `new` is the same constructor; a wrong field type is a compile error.
        assert_eq!(lisp.eval("(type (new Point 1 2))").unwrap(), ":Point");
        let err = lisp.eval(r#"(Point. "a" 2)"#).unwrap_err().to_string();
        assert!(err.contains("Point") && err.contains("String"), "{err}");
        // The {i8, i64} padding case, live.
        lisp.eval("(defnativestruct Mixed [c@I8 n@I64])").unwrap();
        lisp.eval("(def m (Mixed. -3 7))").unwrap();
        assert_eq!(lisp.eval("(ptr-deref m I8)").unwrap(), "-3");
        assert_eq!(lisp.eval("(ptr-deref (ptr+ m 8) I64)").unwrap(), "7");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn an_embedded_struct_is_copied_into_its_parent() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct V2 [x@F32 y@F32])").unwrap();
        lisp.eval("(defnativestruct Cam [offset@V2 zoom@F32])").unwrap();
        lisp.eval("(def c (Cam. (V2. 1 2) 3))").unwrap();
        assert_eq!(lisp.eval("(= (ptr-deref c F32) 1.0)").unwrap(), "true");
        assert_eq!(lisp.eval("(= (ptr-deref (ptr+ c 4) F32) 2.0)").unwrap(), "true");
        assert_eq!(lisp.eval("(= (ptr-deref (ptr+ c 8) F32) 3.0)").unwrap(), "true");
        // A copy, not a reference: writing the source afterwards changes nothing.
        lisp.eval("(def v (V2. 5 6))").unwrap();
        lisp.eval("(def c2 (Cam. v 0))").unwrap();
        lisp.eval("(ptr-set! v F32 9)").unwrap();
        assert_eq!(lisp.eval("(= (ptr-deref c2 F32) 5.0)").unwrap(), "true");
        // The embedded slot wants a V2*, not a scalar.
        let err = lisp.eval("(Cam. 1 2)").unwrap_err().to_string();
        assert!(err.contains("Cam") && err.contains("Int"), "{err}");
    }

    #[test]
    fn a_typed_pointer_keeps_its_struct_where_the_static_type_is_gone() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct Point [x@F64 y@F64])").unwrap();
        lisp.eval("(defnativestruct Other [n@I32])").unwrap();
        lisp.eval("(defprotocol Describe (describe [x]))").unwrap();
        lisp.eval(r#"(extend-type Point Describe (describe [p] "a point"))"#).unwrap();
        lisp.eval(r#"(extend-type Other Describe (describe [o] "an other"))"#).unwrap();
        assert_eq!(lisp.eval("(describe (Point. 1 2))").unwrap(), "a point");
        assert_eq!(lisp.eval("(describe (Other. 1))").unwrap(), "an other");
        // Through a tag-typed specialization the static type is only "a
        // pointer"; the header's type id still picks the impl.
        lisp.eval("(def d (fn [x] (describe x)))").unwrap();
        assert_eq!(lisp.eval("(d (Other. 1))").unwrap(), "an other");
        assert_eq!(lisp.eval("(d (Point. 1 2))").unwrap(), "a point");
        lisp.eval("(def xs (list (Point. 1 2) (Other. 3)))").unwrap();
        assert_eq!(lisp.eval("(type (car xs))").unwrap(), ":Point");
        assert_eq!(lisp.eval("(type (car (cdr xs)))").unwrap(), ":Other");
        // A void* stays a void*, and an opaque struct has no constructor.
        assert_eq!(lisp.eval("(type NULL)").unwrap(), ":Ptr");
        lisp.eval("(defnativestruct H)").unwrap();
        let err = lisp.eval("(H.)").unwrap_err().to_string();
        assert!(err.contains("opaque"), "{err}");
    }

    #[test]
    fn a_struct_field_read_is_a_native_load_at_its_offset() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct Point [x@F64 y@F64])").unwrap();
        lisp.eval("(def p (Point. 1.5 2.5))").unwrap();
        assert_eq!(lisp.eval("(.x p)").unwrap(), "1.5");
        assert_eq!(lisp.eval("(.y p)").unwrap(), "2.5");
        assert_eq!(itype(&mut lisp, "(.x p)"), "Float^Native");
        assert_eq!(lisp.eval("(+ (.x p) (.y p))").unwrap(), "4.0");
        lisp.eval("(defnativestruct Mixed [c@I8 n@I64 s@CStr])").unwrap();
        lisp.eval(r#"(def m (Mixed. -3 7 "seven"))"#).unwrap();
        assert_eq!(lisp.eval("(.c m)").unwrap(), "-3");
        assert_eq!(lisp.eval("(.n m)").unwrap(), "7");
        assert_eq!(itype(&mut lisp, "(.n m)"), "Int^Native");
        assert_eq!(lisp.eval("(.s m)").unwrap(), "seven");
        // Field names are checked against the definition, statically.
        let err = lisp.eval("(.z p)").unwrap_err().to_string();
        assert!(err.contains(":z") && err.contains("Point"), "{err}");
        // A void* has no fields: the fix is an annotation, and the error says so.
        let err = lisp.eval("(.x NULL)").unwrap_err().to_string();
        assert!(err.contains("void*") && err.contains("p@Point"), "{err}");
        // A NULL struct pointer traps gracefully.
        lisp.eval("(def fx (fn [p@Point] (.x p)))").unwrap();
        let err = lisp.eval("(fx NULL)").unwrap_err().to_string();
        assert!(err.contains("NULL"), "{err}");
        assert_eq!(lisp.eval("(fx p)").unwrap(), "1.5");
    }

    #[test]
    fn an_embedded_struct_field_is_a_pointer_into_its_parent() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct V2 [x@F32 y@F32])").unwrap();
        lisp.eval("(defnativestruct Cam [offset@V2 zoom@F32])").unwrap();
        lisp.eval("(def c (Cam. (V2. 1 2) 3))").unwrap();
        assert_eq!(itype(&mut lisp, "(.offset c)"), "(Ptr V2)^Boxed");
        assert_eq!(lisp.eval("(type (.offset c))").unwrap(), ":V2");
        assert_eq!(lisp.eval("(= (.y (.offset c)) 2.0)").unwrap(), "true");
        assert_eq!(lisp.eval("(= (.zoom c) 3.0)").unwrap(), "true");
        // Into the parent, not a copy: a write through it is visible in the parent.
        lisp.eval("(ptr-set! (.offset c) F32 9)").unwrap();
        assert_eq!(lisp.eval("(= (.x (.offset c)) 9.0)").unwrap(), "true");
        assert_eq!(lisp.eval("(= (ptr-deref c F32) 9.0)").unwrap(), "true");
    }

    #[test]
    fn a_field_read_on_a_pointer_stamped_with_another_struct_traps_gracefully() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct Point [x@F64 y@F64])").unwrap();
        lisp.eval("(defnativestruct Other [n@I32])").unwrap();
        lisp.eval("(def n-of (fn [o@Other] (.n o)))").unwrap();
        // Statically a Point* never reaches an Other param (that is a
        // compile error). A phi over two struct pointers is a void*, which a
        // declared Other* accepts (C's rule) — so the header decides.
        let err = lisp.eval("(n-of (Point. 1 2))").unwrap_err().to_string();
        assert!(err.contains("(Ptr Other)") && err.contains("(Ptr Point)"), "{err}");
        lisp.eval("(def pick (fn [c] (if c (Point. 1 2) (Other. 5))))").unwrap();
        assert_eq!(itype(&mut lisp, "(pick (= 1 1))"), "CPtr^Boxed");
        lisp.eval("(def relay (fn [x] (n-of x)))").unwrap();
        assert_eq!(lisp.eval("(relay (pick (= 1 2)))").unwrap(), "5");
        let err = lisp.eval("(relay (pick (= 1 1)))").unwrap_err().to_string();
        assert!(err.contains("expected a Other") && err.contains("found a Point"), "{err}");
        // An unstamped void* is the programmer's word, and passes.
        lisp.eval("(defnative malloc [n@USize] Ptr)").unwrap();
        lisp.eval("(def raw (malloc 8))").unwrap();
        lisp.eval("(ptr-set! raw I32 11)").unwrap();
        assert_eq!(lisp.eval("(relay raw)").unwrap(), "11");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn set_bang_writes_a_struct_field_in_place() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct Point [x@F64 y@F64])").unwrap();
        lisp.eval("(def p (Point. 1.5 2.5))").unwrap();
        lisp.eval("(def q p)").unwrap();
        // The form yields the stored value; an Int promotes into a float field.
        assert_eq!(lisp.eval("(set! (.x p) 9.25)").unwrap(), "9.25");
        assert_eq!(lisp.eval("(.x p)").unwrap(), "9.25");
        assert_eq!(lisp.eval("(set! (.y p) 3)").unwrap(), "3");
        assert_eq!(lisp.eval("(= (.y p) 3.0)").unwrap(), "true");
        // Pointer semantics: the write is visible through every alias.
        assert_eq!(lisp.eval("(.x q)").unwrap(), "9.25");
        // Narrow and string fields, and an embedded struct (a copy in).
        lisp.eval("(defnativestruct Mixed [c@I8 s@CStr])").unwrap();
        lisp.eval(r#"(def m (Mixed. 1 "one"))"#).unwrap();
        lisp.eval("(set! (.c m) 200)").unwrap();
        assert_eq!(lisp.eval("(.c m)").unwrap(), "-56");
        lisp.eval(r#"(set! (.s m) (str "t" "wo"))"#).unwrap();
        assert_eq!(lisp.eval("(.s m)").unwrap(), "two");
        lisp.eval("(defnativestruct V2 [x@F32 y@F32])").unwrap();
        lisp.eval("(defnativestruct Cam [offset@V2 zoom@F32])").unwrap();
        lisp.eval("(def c (Cam. (V2. 1 2) 3))").unwrap();
        lisp.eval("(def v (V2. 7 8))").unwrap();
        lisp.eval("(set! (.offset c) v)").unwrap();
        lisp.eval("(set! (.x v) 0)").unwrap();
        assert_eq!(lisp.eval("(= (.x (.offset c)) 7.0)").unwrap(), "true");
        assert_eq!(lisp.eval("(= (.y (.offset c)) 8.0)").unwrap(), "true");
    }

    #[test]
    fn set_bang_targets_only_a_struct_field() {
        let mut lisp = new_bare();
        lisp.eval("(defnativestruct Point [x@F64 y@F64])").unwrap();
        lisp.eval("(deftype Rec [x@Int])").unwrap();
        lisp.eval("(def p (Point. 1 2))").unwrap();
        lisp.eval("(def r (Rec. 1))").unwrap();
        let err = lisp.eval("(set! (.x r) 5)").unwrap_err().to_string();
        assert!(err.contains("immutable") && err.contains("assoc"), "{err}");
        let err = lisp.eval("(set! p 5)").unwrap_err().to_string();
        assert!(err.contains("(.x p)"), "{err}");
        let err = lisp.eval("(set! (.x NULL) 5)").unwrap_err().to_string();
        assert!(err.contains("void*") && err.contains("p@Point"), "{err}");
        let err = lisp.eval(r#"(set! (.x p) "a")"#).unwrap_err().to_string();
        assert!(err.contains("set!") && err.contains("String"), "{err}");
        let err = lisp.eval("(set! (.z p) 1)").unwrap_err().to_string();
        assert!(err.contains(":z"), "{err}");
        let err = lisp.eval("(set! (.x p))").unwrap_err().to_string();
        assert!(err.contains("expected (set!"), "{err}");
        // The runtime guard and NULL trap apply to writes as to reads.
        lisp.eval("(defnativestruct Other [n@I32])").unwrap();
        lisp.eval("(def bump (fn [o@Other] (set! (.n o) 1)))").unwrap();
        lisp.eval("(def pick (fn [c] (if c (Point. 1 2) (Other. 5))))").unwrap();
        lisp.eval("(def relay (fn [x] (bump x)))").unwrap();
        assert_eq!(lisp.eval("(relay (pick (= 1 2)))").unwrap(), "1");
        let err = lisp.eval("(relay (pick (= 1 1)))").unwrap_err().to_string();
        assert!(err.contains("expected a Other") && err.contains("found a Point"), "{err}");
        let err = lisp.eval("(bump NULL)").unwrap_err().to_string();
        assert!(err.contains("NULL"), "{err}");
        assert_eq!(lisp.eval("(.x p)").unwrap(), "1.0");
    }

    /// A runtime helper that only BORROWS a value must leave its refcount
    /// where it was — through `count`, `=`, `type`, `str`, `println`, a map
    /// or set keyed by it, and the rest. Before `call_borrowing` every one
    /// of these retained (or minted) a reference nobody released: one leaked
    /// ref per argument per evaluation. Positive control at the end: a `def`
    /// alias DOES move the count, so the probe is live.
    #[test]
    fn borrowing_helpers_and_literal_keys_do_not_leak_a_reference() {
        let mut lisp = new_bare();
        lisp.eval("(def xs (list 1 2))").unwrap();
        lisp.eval("(def kw :k)").unwrap();
        let xs0 = lisp.global_refcount("xs").unwrap();
        let kw0 = lisp.global_refcount("kw").unwrap();
        for form in ["(count xs)", "(first xs)", "(rest xs)", "(seq xs)", "(empty? xs)", "(nth xs 0)",
                     "(= xs xs)", "(type xs)", "(str xs)", "(println xs)", "(conj [] xs)",
                     "(get {kw xs} kw)", "(count #{kw})", "(contains? #{kw} kw)", "(dissoc {kw 1} kw)",
                     "(assoc {} kw xs)", "(count {})"] {
            for _ in 0..3 {
                lisp.eval(form).unwrap();
            }
            assert_eq!(lisp.global_refcount("xs").unwrap(), xs0, "{form} moved xs's refcount");
            assert_eq!(lisp.global_refcount("kw").unwrap(), kw0, "{form} moved kw's refcount");
        }
        lisp.eval("(def alias xs)").unwrap();
        assert_eq!(lisp.global_refcount("xs").unwrap(), xs0 + 1, "the probe must see a real retain");
    }

    #[test]
    fn error_raises_a_graceful_runtime_error() {
        let mut lisp = new_bare();
        let err = lisp.eval(r#"(error "boom")"#).unwrap_err().to_string();
        assert!(err.contains("boom"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
        // An error already pending wins: `error` must not paper over the
        // first, most specific message (a macro keeps running after a failed
        // primitive and would otherwise replace "cannot read <x.h>").
        let err = lisp.eval(r#"(do (spit "/nonexistent-dir-xyz/f" "x") (error "later"))"#).unwrap_err().to_string();
        assert!(err.contains("spit") && !err.contains("later"), "{err}");
    }

    #[test]
    fn spit_writes_a_file() {
        let mut lisp = new_bare();
        let path = std::env::temp_dir().join(format!("tantalisp-spit-{}.txt", std::process::id()));
        lisp.eval(&format!(r#"(spit "{}" "hello\nworld")"#, path.display())).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello\nworld");
        let err = lisp.eval(r#"(spit "/nonexistent-dir-xyz/f" "x")"#).unwrap_err().to_string();
        assert!(err.contains("spit"), "{err}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn native_decls_answers_data_for_a_header() {
        let mut lisp = new_import_native_lisp();
        lisp.eval(r#"(def ds (native-decls "sqlite3" "sqlite3.h" []))"#).unwrap();
        assert!(lisp.eval("(count ds)").unwrap().parse::<i64>().unwrap() > 200);
        lisp.eval("(def o (some (fn [d] (if (= (get d :name) 'sqlite3_open) d nil)) ds))").unwrap();
        assert_eq!(lisp.eval("(get o :kind)").unwrap(), ":function");
        assert_eq!(lisp.eval("(get o :params)").unwrap(), "[(@ filename CStr) (@ ppDb Ptr)]");
        assert_eq!(lisp.eval("(get o :return)").unwrap(), "I32");
        lisp.eval("(def m (some (fn [d] (if (= (get d :name) 'sqlite3_mprintf) d nil)) ds))").unwrap();
        assert_eq!(lisp.eval("(get m :kind)").unwrap(), ":skipped");
        assert_eq!(lisp.eval("(get m :reason)").unwrap(), "variadic");
        lisp.eval("(def k (some (fn [d] (if (= (get d :name) 'SQLITE_ROW) d nil)) ds))").unwrap();
        assert_eq!(lisp.eval("(get k :kind)").unwrap(), ":constant");
        assert_eq!(lisp.eval("(get k :value)").unwrap(), "100");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn import_native_binds_constants_and_null_is_a_language_constant() {
        let mut lisp = new_import_native_lisp();
        lisp.eval(r#"(import-native "sqlite3" :refer [SQLITE_OK SQLITE_ROW sqlite3_open sqlite3_exec sqlite3_close])"#).unwrap();
        assert_eq!(lisp.eval("SQLITE_OK").unwrap(), "0");
        assert_eq!(lisp.eval("SQLITE_ROW").unwrap(), "100");
        assert_eq!(lisp.eval("NULL").unwrap(), "#<ptr 0x0>");
        assert_eq!(lisp.eval("(null? NULL)").unwrap(), "true");
        assert_eq!(lisp.eval("(if NULL 1 2)").unwrap(), "2");
        assert_eq!(lisp.eval("(nil? NULL)").unwrap(), "false");
        assert_eq!(itype(&mut lisp, "NULL"), "CPtr^Boxed");
        lisp.eval("(defnative malloc [n@USize] Ptr)").unwrap();
        lisp.eval("(def cell (malloc 8))").unwrap();
        assert_eq!(lisp.eval(r#"(= (sqlite3_open ":memory:" cell) SQLITE_OK)"#).unwrap(), "true");
        lisp.eval("(def db (ptr-deref cell Ptr))").unwrap();
        assert_eq!(lisp.eval(r#"(sqlite3_exec db "CREATE TABLE t(n INT)" NULL NULL NULL)"#).unwrap(), "0");
        assert_eq!(lisp.eval("(sqlite3_close db)").unwrap(), "0");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn import_native_refer_all_includes_constants() {
        let mut lisp = new_import_native_lisp();
        lisp.eval(r#"(import-native "sqlite3")"#).unwrap();
        assert_eq!(lisp.eval("SQLITE_DONE").unwrap(), "101");
        assert_eq!(lisp.eval("(+ SQLITE_ROW 1)").unwrap(), "101");
    }

    #[test]
    fn import_native_include_path_finds_a_header_off_the_search_path() {
        let dir = std::env::temp_dir().join(format!("tantalisp-inc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tl_inc.h"), "#define TL_ANSWER 42\nunsigned long strlen(const char *s);\n").unwrap();
        let mut lisp = new_import_native_lisp();
        let err = lisp.eval(r#"(import-native "sqlite3" :header "tl_inc.h" :refer [strlen])"#).unwrap_err().to_string();
        assert!(err.contains("tl_inc.h"), "{err}");
        lisp.eval(&format!(r#"(import-native "sqlite3" :header "tl_inc.h" :include-path ["{}"] :refer [strlen TL_ANSWER])"#, dir.display())).unwrap();
        assert_eq!(lisp.eval(r#"(strlen "abcd")"#).unwrap(), "4");
        assert_eq!(lisp.eval("TL_ANSWER").unwrap(), "42");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn gen_native_bindings_writes_a_requireable_namespace() {
        std::fs::create_dir_all("target/gentest").unwrap();
        let mut lisp = new_import_native_lisp();
        lisp.eval(r#"(gen-native-bindings "sqlite3" target.gentest.sqlite3 "target/gentest/sqlite3.tlsp" :refer [sqlite3_libversion SQLITE_ROW])"#).unwrap();
        let text = std::fs::read_to_string("target/gentest/sqlite3.tlsp").unwrap();
        assert!(text.starts_with("(in-ns target.gentest.sqlite3)\n(native-load \"sqlite3\")\n"), "{text}");
        assert!(text.contains("(defnative sqlite3_libversion [] CStr)"), "{text}");
        assert!(text.contains("(def SQLITE_ROW 100)"), "{text}");
        lisp.eval("(require '[target.gentest.sqlite3 :refer [sqlite3_libversion SQLITE_ROW]])").unwrap();
        assert!(lisp.eval("(sqlite3_libversion)").unwrap().starts_with("3."));
        assert_eq!(lisp.eval("SQLITE_ROW").unwrap(), "100");
        // :refer :all writes every binding and the skips as comments.
        lisp.eval(r#"(gen-native-bindings "sqlite3" target.gentest.sqlite3all "target/gentest/sqlite3all.tlsp")"#).unwrap();
        let text = std::fs::read_to_string("target/gentest/sqlite3all.tlsp").unwrap();
        assert!(text.contains(";; skipped sqlite3_mprintf (variadic)"), "{text}");
        assert!(text.contains("(defnative sqlite3_open [(@ filename CStr) (@ ppDb Ptr)] I32)"), "{text}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn import_native_binds_the_named_functions() {
        let mut lisp = new_import_native_lisp();
        lisp.eval(r#"(import-native "sqlite3" :refer [sqlite3_libversion sqlite3_libversion_number])"#).unwrap();
        assert!(lisp.eval("(sqlite3_libversion)").unwrap().starts_with("3."));
        assert!(lisp.eval("(sqlite3_libversion_number)").unwrap().parse::<i64>().unwrap() > 3000000);
        let err = lisp.eval("(sqlite3_threadsafe)").unwrap_err().to_string();
        assert!(err.contains("undefined"), "not referred, so not bound: {err}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn import_native_twice_is_idempotent() {
        let mut lisp = new_import_native_lisp();
        lisp.eval(r#"(import-native "sqlite3" :refer [sqlite3_libversion])"#).unwrap();
        lisp.eval(r#"(import-native "sqlite3" :refer [sqlite3_libversion sqlite3_threadsafe])"#).unwrap();
        assert!(lisp.eval("(sqlite3_libversion)").unwrap().starts_with("3."));
        assert!(lisp.take_warnings().is_empty(), "an identical redeclaration is silent");
        // A changed signature is last-wins with a warning, as with protocols.
        lisp.eval("(defnative sqlite3_libversion [] Ptr)").unwrap();
        assert!(lisp.take_warnings().iter().any(|w| w.contains("sqlite3_libversion")));
        assert!(lisp.eval("(sqlite3_libversion)").unwrap().starts_with("#<ptr"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn import_native_refer_all_binds_everything_bindable() {
        let mut lisp = new_import_native_lisp();
        lisp.eval(r#"(import-native "sqlite3")"#).unwrap();
        assert!(lisp.eval("(sqlite3_libversion)").unwrap().starts_with("3."));
        lisp.eval("(sqlite3_threadsafe)").unwrap();
        let err = lisp.eval(r#"(sqlite3_mprintf "x")"#).unwrap_err().to_string();
        assert!(err.contains("undefined"), "variadic: skipped, not bound: {err}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn import_native_errors_on_an_unbindable_or_unknown_name() {
        let mut lisp = new_import_native_lisp();
        let err = lisp.eval(r#"(import-native "sqlite3" :refer [sqlite3_mprintf])"#).unwrap_err().to_string();
        assert!(err.contains("sqlite3_mprintf") && err.contains("variadic"), "{err}");
        let err = lisp.eval(r#"(import-native "sqlite3" :refer [no_such_fn])"#).unwrap_err().to_string();
        assert!(err.contains("no_such_fn"), "{err}");
        let err = lisp.eval(r#"(import-native "no-such-lib-xyz")"#).unwrap_err().to_string();
        assert!(err.contains("no-such-lib-xyz"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn import_native_binds_structs_by_value_functions_and_struct_constants() {
        let dir = std::env::temp_dir().join(format!("tantalisp-structs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tl_libc_structs.h"), concat!(
            "typedef struct { int quot; int rem; } div_t;\n",
            "div_t div(int numer, int denom);\n",
            "typedef struct Color { unsigned char r, g, b, a; } Color;\n",
            "#define CLITERAL(type) (type)\n",
            "#define RAYWHITE CLITERAL(Color){ 245, 245, 245, 255 }\n")).unwrap();
        let opts = format!(r#":header "tl_libc_structs.h" :include-path ["{}"] :refer [div RAYWHITE]"#, dir.display());
        let import = format!(r#"(import-native "/usr/lib/libSystem.B.dylib" {opts})"#);
        let mut lisp = new_import_native_lisp();
        lisp.eval(&import).unwrap();
        assert_eq!(lisp.eval("(.rem (div 17 5))").unwrap(), "2");
        assert_eq!(lisp.eval("(type RAYWHITE)").unwrap(), ":Color");
        assert_eq!(lisp.eval("(.g RAYWHITE)").unwrap(), "245");
        lisp.eval(&import).unwrap();
        assert_eq!(lisp.eval("(.quot (div 17 5))").unwrap(), "3");
        let warnings = lisp.take_warnings();
        assert!(warnings.is_empty(), "importing twice is silent: {warnings:?}");

        std::fs::create_dir_all("target/gentest").unwrap();
        lisp.eval(&format!(r#"(gen-native-bindings "/usr/lib/libSystem.B.dylib" target.gentest.libcstructs "target/gentest/libcstructs.tlsp" {opts})"#)).unwrap();
        let text = std::fs::read_to_string("target/gentest/libcstructs.tlsp").unwrap();
        let struct_at = text.find("(defnativestruct div_t [(@ quot I32) (@ rem I32)])").expect(&text);
        let fn_at = text.find("(defnative div [(@ numer I32) (@ denom I32)] div_t)").expect(&text);
        assert!(struct_at < fn_at, "{text}");
        assert!(text.contains("(defnativestruct Color [(@ r U8) (@ g U8) (@ b U8) (@ a U8)])"), "{text}");
        assert!(text.contains("(def RAYWHITE (new Color 245 245 245 255))"), "{text}");
        let mut fresh = new_import_native_lisp();
        fresh.eval("(require '[target.gentest.libcstructs :refer [div RAYWHITE]])").unwrap();
        assert_eq!(fresh.eval("(.rem (div 7 2))").unwrap(), "1");
        assert_eq!(fresh.eval("(.a RAYWHITE)").unwrap(), "255");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn ns_import_native_clause_binds_like_a_require() {
        let mut lisp = new_import_native_lisp();
        lisp.eval(r#"(ns app (:import-native ["sqlite3" :refer [sqlite3_libversion]]))"#).unwrap();
        assert!(lisp.eval("(sqlite3_libversion)").unwrap().starts_with("3."));
    }

    #[test]
    fn a_wrapper_param_narrows_to_cptr_by_backward_inference() {
        let mut lisp = new_bare();
        lisp.eval("(defnative free [p@Ptr] Void)").unwrap();
        lisp.eval("(def release (fn [p] (free p)))").unwrap();
        assert_eq!(lisp.eval("(first (get (fn-type release) :implied-params))").unwrap(), "CPtr");
        assert_eq!(lisp.eval("(count (get (fn-type release) :specializations))").unwrap(), "0");
    }

    #[test]
    fn int_char_is_the_inverse_of_char_int() {
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(int-char 65)").unwrap(), r"\A");
        assert_eq!(lisp.eval("(int-char 955)").unwrap(), r"\λ");
        assert_eq!(lisp.eval(r#"(= (int-char 97) (char-at "a" 0))"#).unwrap(), "true");
        assert_eq!(lisp.eval("(char-int (int-char 955))").unwrap(), "955");
        assert_eq!(lisp.eval(r#"(map (fn [c] (int-char (+ (char-int c) 1))) "abc")"#).unwrap(), r"(\b \c \d)");
        lisp.eval("(defnative toupper [c@I32] I32)").unwrap();
        assert_eq!(
            lisp.eval(r#"(reduce (fn [acc c] (str acc (int-char (toupper (char-int c))))) "" "hello")"#).unwrap(),
            "HELLO");
    }

    #[test]
    fn extend_type_overriding_a_user_impl_warns_observably() {
        let mut lisp = new_bare();
        lisp.eval("(defprotocol Len (len [x]))").unwrap();
        lisp.eval("(extend-type String Len (len [s] 1))").unwrap();
        assert!(lisp.take_warnings().is_empty());
        lisp.eval("(extend-type String Len (len [s] 2))").unwrap();
        let warnings = lisp.take_warnings();
        assert!(warnings.iter().any(|w| w.contains("overriding") && w.contains("len")), "{warnings:?}");
        assert_eq!(lisp.eval(r#"(len "abc")"#).unwrap(), "2");
    }

    // --- runtime traps abandon the form -----------------------------------

    #[test]
    fn a_trap_abandons_the_rest_of_the_form() {
        let mut lisp = new_bare();
        let err = lisp.eval("(do (def flag 1) (first '()) (def flag 2))").unwrap_err().to_string();
        assert!(err.contains("first"), "{err}");
        assert_eq!(lisp.eval("flag").unwrap(), "1");
    }

    #[test]
    fn error_abandons_the_form() {
        let mut lisp = new_bare();
        let err = lisp.eval(r#"(do (error "boom") (def after 1))"#).unwrap_err().to_string();
        assert!(err.contains("boom"), "{err}");
        assert!(lisp.eval("after").is_err());
    }

    #[test]
    fn a_trap_under_map_fails_the_form_instead_of_yielding_nil() {
        let mut lisp = new_lisp();
        lisp.eval("(def hits (make-array Int 1))").unwrap();
        let err = lisp.eval("(map (fn [x] (do (aset! hits 0 (+ (aget hits 0) 1)) (nth [1] x))) (list 5 0 0))")
            .unwrap_err().to_string();
        assert!(err.contains("nth"), "{err}");
        assert_eq!(lisp.eval("(aget hits 0)").unwrap(), "1");
        assert_eq!(lisp.eval("(map (fn [x] (nth [1 2] x)) (list 0 1))").unwrap(), "(1 2)");
    }

    #[test]
    fn a_trap_inside_a_dynamically_specialized_call_is_raised_through_it() {
        let mut lisp = new_lisp();
        lisp.eval("(def hits (make-array Int 1))").unwrap();
        lisp.eval("(def g (fn [x] (let [v (nth x 5)] (aset! hits 0 (+ (aget hits 0) 1)) v)))").unwrap();
        let err = lisp.eval("(map g (list [1] [2]))").unwrap_err().to_string();
        assert!(err.contains("nth"), "{err}");
        assert_eq!(lisp.eval("(aget hits 0)").unwrap(), "0");
        assert_eq!(lisp.eval("(g [0 1 2 3 4 5 6])").unwrap(), "5");
    }

    #[test]
    fn a_trap_inside_a_dynamically_dispatched_method_is_raised_through_it() {
        let mut lisp = new_bare();
        lisp.eval("(defprotocol Head (head [x]))").unwrap();
        lisp.eval("(deftype Cell [v])").unwrap();
        lisp.eval("(def hits (make-array Int 1))").unwrap();
        lisp.eval("(extend-type Cell Head (head [c] (let [v (first (.v c))] (aset! hits 0 1) v)))").unwrap();
        let err = lisp.eval("(head (first (list (Cell '()) 1)))").unwrap_err().to_string();
        assert!(err.contains("first"), "{err}");
        assert_eq!(lisp.eval("(aget hits 0)").unwrap(), "0");
        assert_eq!(lisp.eval("(head (first (list (Cell (list 7)) 1)))").unwrap(), "7");
    }

    #[test]
    fn a_trapping_loop_stops_at_the_first_trap() {
        let mut lisp = new_bare();
        lisp.eval("(def hits (make-array Int 1))").unwrap();
        lisp.eval("(def spin (fn [n] (if (> n 0) (do (first '()) (aset! hits 0 (+ (aget hits 0) 1)) (spin (- n 1))) nil)))").unwrap();
        assert!(lisp.eval("(spin 100000000)").is_err());
        assert_eq!(lisp.eval("(aget hits 0)").unwrap(), "0");
    }

    // ===== Atoms =====

    #[test]
    fn an_atom_holds_a_value_across_repl_lines() {
        let mut lisp = new_bare();
        lisp.eval("(def a (atom 1))").unwrap();
        assert_eq!(lisp.eval("@a").unwrap(), "1");
        assert_eq!(lisp.eval("(reset! a 2)").unwrap(), "2");
        assert_eq!(lisp.eval("(deref a)").unwrap(), "2");
        assert_eq!(lisp.eval("a").unwrap(), "#<atom 2>");
    }

    #[test]
    fn an_unannotated_atom_takes_any_value() {
        let mut lisp = new_bare();
        lisp.eval("(deftype P [x@Int])").unwrap();
        lisp.eval("(def a (atom nil))").unwrap();
        assert_eq!(lisp.eval("@a").unwrap(), "nil");
        assert_eq!(lisp.eval("(do (reset! a 1) @a)").unwrap(), "1");
        assert_eq!(lisp.eval("(+ @a 1)").unwrap(), "2");
        assert_eq!(lisp.eval(r#"(do (reset! a "s") @a)"#).unwrap(), "s");
        assert_eq!(lisp.eval("(do (reset! a (P. 7)) (.x @a))").unwrap(), "7");
        assert_eq!(lisp.eval("(do (reset! a [1 2]) (count @a))").unwrap(), "2");
    }

    #[test]
    fn an_atom_is_compared_by_identity_and_is_truthy() {
        let mut lisp = new_bare();
        lisp.eval("(def a (atom 1))").unwrap();
        assert_eq!(lisp.eval("(= a a)").unwrap(), "true");
        assert_eq!(lisp.eval("(= (atom 1) (atom 1))").unwrap(), "false");
        assert_eq!(lisp.eval("(type a)").unwrap(), ":Atom");
        assert_eq!(lisp.eval("(if (atom nil) 1 2)").unwrap(), "1");
        assert_eq!(lisp.eval("(let [b a] (reset! b 5) @a)").unwrap(), "5");
    }

    #[test]
    fn a_deref_survives_a_later_reset() {
        let mut lisp = new_bare();
        lisp.eval(r#"(def a (atom (str "a" "b")))"#).unwrap();
        assert_eq!(lisp.eval(r#"(let [v @a] (reset! a "x") v)"#).unwrap(), "ab");
        assert_eq!(lisp.eval("@a").unwrap(), "x");
    }

    #[test]
    fn swap_applies_a_function_to_the_current_value() {
        let mut lisp = new_lisp();
        lisp.eval("(def a (atom 1))").unwrap();
        assert_eq!(lisp.eval("(swap! a inc)").unwrap(), "2");
        assert_eq!(lisp.eval("(swap! a + 10 20)").unwrap(), "32");
        lisp.eval("(def m (atom {:score 0}))").unwrap();
        lisp.eval("(swap! m assoc :score 10)").unwrap();
        assert_eq!(lisp.eval("(get @m :score)").unwrap(), "10");
    }

    #[test]
    fn swap_evaluates_its_atom_expression_once() {
        let mut lisp = new_lisp();
        lisp.eval("(def a (atom 0))").unwrap();
        lisp.eval("(def picks (atom 0))").unwrap();
        lisp.eval("(defn pick [] (do (reset! picks (+ @picks 1)) a))").unwrap();
        lisp.eval("(swap! (pick) inc)").unwrap();
        assert_eq!(lisp.eval("@picks").unwrap(), "1");
        assert_eq!(lisp.eval("@a").unwrap(), "1");
    }

    #[test]
    fn an_atom_captured_by_a_closure_is_shared_with_it() {
        let mut lisp = new_lisp();
        lisp.eval("(def counter (let [n (atom 0)] (fn [] (swap! n inc))))").unwrap();
        lisp.eval("(counter)").unwrap();
        lisp.eval("(counter)").unwrap();
        assert_eq!(lisp.eval("(counter)").unwrap(), "3");
        lisp.eval("(def a (atom 1))").unwrap();
        lisp.eval("(def bump (fn [] (reset! a (+ @a 1))))").unwrap();
        lisp.eval("(bump)").unwrap();
        assert_eq!(lisp.eval("@a").unwrap(), "2");
    }

    #[test]
    fn atoms_work_through_functions_loops_and_hofs() {
        let mut lisp = new_lisp();
        lisp.eval("(defn lp [c n] (if (> n 0) (do (swap! c + n) (lp c (- n 1))) @c))").unwrap();
        assert_eq!(lisp.eval("(lp (atom 0) 100000)").unwrap(), "5000050000");
        assert_eq!(lisp.eval("(map deref (list (atom 1) (atom 2)))").unwrap(), "(1 2)");
        assert_eq!(lisp.eval("(map (fn [a] (reset! a 9)) (list (atom 1)))").unwrap(), "(9)");
        assert_eq!(lisp.eval("(deref (first (map atom (list 4))))").unwrap(), "4");
        assert_eq!(lisp.eval("(loop [i 0 a (atom 0)] (if (< i 10) (do (swap! a + i) (recur (+ i 1) a)) @a))").unwrap(), "45");
    }

    #[test]
    fn swap_steps_a_record_held_in_an_atom() {
        let mut lisp = new_lisp();
        lisp.eval("(deftype P [x@Int])").unwrap();
        lisp.eval("(def s (atom (P. 1)))").unwrap();
        lisp.eval("(defn step [p@P] (P. (+ (.x p) 1)))").unwrap();
        lisp.eval("(swap! s step)").unwrap();
        lisp.eval("(swap! s step)").unwrap();
        assert_eq!(lisp.eval("(.x @s)").unwrap(), "3");
    }

    #[test]
    fn deref_and_reset_reject_a_non_atom() {
        let mut lisp = new_bare();
        let err = lisp.eval("(deref 5)").unwrap_err().to_string();
        assert!(err.contains("deref") && err.contains("Atom"), "{err}");
        let err = lisp.eval("(reset! [1] 2)").unwrap_err().to_string();
        assert!(err.contains("reset!") && err.contains("Atom"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn a_trap_leaves_an_atom_at_its_last_completed_store() {
        let mut lisp = new_lisp();
        lisp.eval("(def a (atom 1))").unwrap();
        assert!(lisp.eval("(do (reset! a 2) (first '()) (reset! a 3))").is_err());
        assert_eq!(lisp.eval("@a").unwrap(), "2");
        assert!(lisp.eval("(swap! a (fn [v] (first '())))").is_err());
        assert_eq!(lisp.eval("@a").unwrap(), "2");
    }

    #[test]
    fn atom_operations_do_not_leak_or_drop_a_reference() {
        let mut lisp = new_lisp();
        lisp.eval(r#"(def s (str "a" "b"))"#).unwrap();
        lisp.eval(r#"(def t (str "c" "d"))"#).unwrap();
        let s0 = lisp.global_refcount("s").unwrap();
        let t0 = lisp.global_refcount("t").unwrap();
        lisp.eval("(def a (atom s))").unwrap();
        assert_eq!(lisp.global_refcount("s").unwrap(), s0 + 1, "the cell holds one reference");
        for form in ["@a", "(deref a)", "(reset! a s)", "(count @a)", "(= @a s)",
                     "(let [v @a] (reset! a s) v)", "(swap! a (fn [v] v))",
                     "(do (reset! a t) (reset! a s))", "(str a)", "(println a)", "(type a)",
                     "(deref (atom s))", "(reset! (atom t) s)"] {
            for _ in 0..3 {
                lisp.eval(form).unwrap();
            }
            assert_eq!(lisp.global_refcount("s").unwrap(), s0 + 1, "{form} moved s's refcount");
            assert_eq!(lisp.global_refcount("t").unwrap(), t0, "{form} moved t's refcount");
        }
        lisp.eval("(reset! a t)").unwrap();
        assert_eq!(lisp.global_refcount("s").unwrap(), s0, "the old value is released on reset!");
        assert_eq!(lisp.global_refcount("t").unwrap(), t0 + 1);
        lisp.eval("(def a nil)").unwrap();
        assert_eq!(lisp.global_refcount("t").unwrap(), t0, "freeing the cell releases what it held");
    }

    // ===== Typed atoms and (Atom T) views =====

    #[test]
    fn an_atom_annotated_where_it_is_created_is_a_typed_cell() {
        let mut lisp = new_lisp();
        lisp.eval("(def a (atom 1)@(Atom Int))").unwrap();
        assert_eq!(itype(&mut lisp, "a"), "Atom<Int>^Boxed");
        assert_eq!(itype(&mut lisp, "@a"), "Int^Boxed");
        assert_eq!(lisp.eval("(+ @a 1)").unwrap(), "2");
        assert_eq!(lisp.eval("(do (reset! a 5) @a)").unwrap(), "5");
        let err = lisp.eval(r#"(reset! a "s")"#).unwrap_err().to_string();
        assert!(err.contains("cannot store a String into an (Atom Int)"), "{err}");
        assert_eq!(lisp.eval("@a").unwrap(), "5");
        // The prefix spelling and the macro are the same thing.
        lisp.eval("(def b (@ (atom 1) (Atom Int)))").unwrap();
        lisp.eval("(def c (typed-atom 1 Int))").unwrap();
        assert_eq!(itype(&mut lisp, "b"), "Atom<Int>^Boxed");
        assert_eq!(itype(&mut lisp, "c"), "Atom<Int>^Boxed");
    }

    #[test]
    fn a_typed_atom_rejects_an_initial_value_of_the_wrong_type() {
        let mut lisp = new_lisp();
        let err = lisp.eval(r#"(atom "s")@(Atom Int)"#).unwrap_err().to_string();
        assert!(err.contains("cannot create an (Atom Int) holding a String"), "{err}");
        let err = lisp.eval(r#"(typed-atom "s" Int)"#).unwrap_err().to_string();
        assert!(err.contains("cannot create an (Atom Int) holding a String"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn an_annotation_on_a_later_use_types_the_creation() {
        let mut lisp = new_bare();
        // `a` and `b` are one cell, so the String store is rejected at compile
        // time — also when it is written before the annotation.
        let err = lisp.eval(r#"(let [a (atom 1) b (@ a (Atom Int))] (reset! a "s") (+ @b 1))"#)
            .unwrap_err().to_string();
        assert!(err.contains("cannot store a String into an (Atom Int)"), "{err}");
        let err = lisp.eval(r#"(let [a (atom 1)] (reset! a "s") (let [b (@ a (Atom Int))] @b))"#)
            .unwrap_err().to_string();
        assert!(err.contains("cannot store a String into an (Atom Int)"), "{err}");
        assert_eq!(lisp.eval("(let [a (atom 1) b (@ a (Atom Int))] (reset! a 4) (+ @b 1))").unwrap(), "5");
        // Without the annotation the same store is fine: the cell is dynamic.
        assert_eq!(lisp.eval(r#"(let [a (atom 1)] (reset! a "s") @a)"#).unwrap(), "s");
    }

    #[test]
    fn one_cell_cannot_be_annotated_with_two_types() {
        let mut lisp = new_bare();
        let err = lisp.eval("(let [c (atom 0)] (@ c (Atom Int)) (@ c (Atom String)))")
            .unwrap_err().to_string();
        assert!(err.contains("annotated both (Atom Int) and (Atom String)"), "{err}");
    }

    #[test]
    fn a_typed_atom_may_be_wider_than_its_initial_value() {
        let mut lisp = new_lisp();
        lisp.eval("(def n (atom nil)@(Atom (? Int)))").unwrap();
        assert_eq!(lisp.eval("@n").unwrap(), "nil");
        assert_eq!(lisp.eval("(do (reset! n 3) @n)").unwrap(), "3");
        assert_eq!(lisp.eval("(do (reset! n nil) @n)").unwrap(), "nil");
        assert!(lisp.eval(r#"(reset! n "x")"#).is_err());
        lisp.eval("(deftype P [x@Int])").unwrap();
        lisp.eval("(def slot (typed-atom nil (? P)))").unwrap();
        assert_eq!(lisp.eval("(do (reset! slot (P. 4)) (.x @slot))").unwrap(), "4");
    }

    #[test]
    fn an_int_stored_into_a_float_atom_is_widened() {
        let mut lisp = new_lisp();
        lisp.eval("(def f (typed-atom 1.5 Float))").unwrap();
        assert_eq!(lisp.eval("(reset! f 2)").unwrap(), "2.0");
        assert_eq!(lisp.eval("@f").unwrap(), "2.0");
        assert_eq!(lisp.eval("(+ @f 0.5)").unwrap(), "2.5");
    }

    #[test]
    fn a_typed_atom_keeps_calls_on_its_value_static() {
        let mut lisp = new_lisp();
        lisp.eval("(deftype P [x@Int])").unwrap();
        lisp.eval("(defn step [p@P] (P. (+ (.x p) 1)))").unwrap();
        lisp.eval("(def tp (typed-atom (P. 1) P))").unwrap();
        assert_eq!(itype(&mut lisp, "@tp"), "P^Boxed");
        lisp.eval("(defn tick [] (swap! tp step))").unwrap();
        lisp.eval("(tick)").unwrap();
        assert_eq!(lisp.eval("(.x @tp)").unwrap(), "2");
        let err = lisp.eval("(reset! tp 5)").unwrap_err().to_string();
        assert!(err.contains("cannot store an Int into an (Atom P)"), "{err}");
        assert_eq!(lisp.eval("(get (get (first (get (fn-type tick) :specializations)) :calls) :indirect)").unwrap(), "0");
        // The same loop over a dynamic atom calls `step` through runtime
        // dispatch — the difference the annotation buys.
        lisp.eval("(def dp (atom (P. 1)))").unwrap();
        lisp.eval("(defn dtick [] (swap! dp step))").unwrap();
        lisp.eval("(dtick)").unwrap();
        assert_eq!(lisp.eval("(.x @dp)").unwrap(), "2");
        assert_eq!(lisp.eval("(get (get (first (get (fn-type dtick) :specializations)) :calls) :indirect)").unwrap(), "1");
    }

    #[test]
    fn an_annotated_parameter_is_a_view_that_leaves_the_callers_atom_dynamic() {
        let mut lisp = new_lisp();
        lisp.eval("(defn foo [s@(Atom Int)] (+ @s 1))").unwrap();
        lisp.eval("(def s (atom 1))").unwrap();
        assert_eq!(lisp.eval("(foo s)").unwrap(), "2");
        assert_eq!(itype(&mut lisp, "s"), "Atom<Any>^Boxed");
        // Still dynamic for its owner.
        assert_eq!(lisp.eval(r#"(reset! s "x")"#).unwrap(), "x");
        // The view is checked at the read, where the value is not an Int.
        let err = lisp.eval("(foo s)").unwrap_err().to_string();
        assert!(err.contains("reads the atom as an (Atom Int), but it holds a String"), "{err}");
        assert_eq!(lisp.eval("(do (reset! s 41) (foo s))").unwrap(), "42");
    }

    #[test]
    fn a_view_types_its_reads_and_checks_its_writes() {
        let mut lisp = new_lisp();
        lisp.eval("(def s (atom 1))").unwrap();
        lisp.eval("(defn put [c@(Atom Int)] (reset! c 7))").unwrap();
        assert_eq!(lisp.eval("(do (put s) @s)").unwrap(), "7");
        lisp.eval(r#"(defn bad [c@(Atom Int)] (reset! c "no"))"#).unwrap();
        let err = lisp.eval("(bad s)").unwrap_err().to_string();
        assert!(err.contains("cannot store a String into an (Atom Int)"), "{err}");
        assert_eq!(lisp.eval("@s").unwrap(), "7");
        lisp.eval("(defn rd [c@(Atom Int)] @c)").unwrap();
        assert_eq!(lisp.eval("(rd s)").unwrap(), "7");
        assert_eq!(lisp.eval("(get (get (first (get (fn-type rd) :specializations)) :returns) :type)").unwrap(), "Int");
    }

    #[test]
    fn a_view_of_a_global_outlives_the_form_that_made_it() {
        let mut lisp = new_bare();
        lisp.eval("(def a (atom 1))").unwrap();
        lisp.eval("(def b (@ a (Atom Int)))").unwrap();
        assert_eq!(itype(&mut lisp, "a"), "Atom<Any>^Boxed");
        assert_eq!(itype(&mut lisp, "b"), "Atom<Int>^Boxed");
        assert_eq!(lisp.eval("(+ @b 1)").unwrap(), "2");
        assert_eq!(lisp.eval(r#"(reset! a "s")"#).unwrap(), "s");
        let err = lisp.eval("@b").unwrap_err().to_string();
        assert!(err.contains("reads the atom as an (Atom Int), but it holds a String"), "{err}");
    }

    #[test]
    fn a_view_need_not_match_the_cells_own_type() {
        let mut lisp = new_lisp();
        lisp.eval("(def n (typed-atom nil (? Int)))").unwrap();
        lisp.eval("(defn rd [c@(Atom Int)] (+ @c 1))").unwrap();
        lisp.eval("(reset! n 4)").unwrap();
        assert_eq!(lisp.eval("(rd n)").unwrap(), "5");
        lisp.eval("(reset! n nil)").unwrap();
        let err = lisp.eval("(rd n)").unwrap_err().to_string();
        assert!(err.contains("reads the atom as an (Atom Int), but it holds a Nil"), "{err}");
    }

    #[test]
    fn statically_contradictory_views_are_a_compile_error() {
        let mut lisp = new_lisp();
        lisp.eval("(defn two [x@(Atom Int)] @x)").unwrap();
        lisp.eval("(defn pass [y@(Atom String)] (two y))").unwrap();
        let err = lisp.eval(r#"(pass (atom "q"))"#).unwrap_err().to_string();
        assert!(err.contains("declares parameter 0 as Atom<Int>, cannot be called with Atom<String>"), "{err}");
    }

    #[test]
    fn a_typed_cell_checks_a_store_from_code_that_knows_nothing_about_it() {
        let mut lisp = new_lisp();
        lisp.eval("(def ta (typed-atom 5 Int))").unwrap();
        lisp.eval("(def s (atom 5))").unwrap();
        // A lambda pulled out of a list is called dynamically, so its `c` is
        // typed from the runtime tag alone: an atom of unknown contents.
        lisp.eval(r#"(def fs (list (fn [c] (reset! c "str")) 1))"#).unwrap();
        let err = lisp.eval("((first fs) ta)").unwrap_err().to_string();
        assert!(err.contains("cannot reset! an (Atom Int) to a String"), "{err}");
        assert_eq!(lisp.eval("@ta").unwrap(), "5");
        // The same code stores into a dynamic atom without complaint.
        assert_eq!(lisp.eval("((first fs) s)").unwrap(), "str");
        // Reading a typed cell through such code works.
        lisp.eval("(def gs (list (fn [c] (+ @c 1)) 1))").unwrap();
        assert_eq!(lisp.eval("((first gs) ta)").unwrap(), "6");
    }

    #[test]
    fn atom_is_a_type_in_every_annotation_position() {
        let mut lisp = new_lisp();
        lisp.eval("(deftype W [score@(Atom Int)])").unwrap();
        lisp.eval("(def w (W. (typed-atom 0 Int)))").unwrap();
        assert_eq!(lisp.eval("(swap! (.score w) + 5)").unwrap(), "5");
        assert_eq!(itype(&mut lisp, "@(.score w)"), "Int^Boxed");
        lisp.eval("(def v [(typed-atom 1 Int) (typed-atom 2 Int)])").unwrap();
        assert_eq!(itype(&mut lisp, "v"), "Vector<Atom<Int>>^Boxed");
        assert_eq!(lisp.eval("(+ @(nth v 0) @(nth v 1))").unwrap(), "3");
        assert_eq!(lisp.eval("(let [c@(Atom Int) (atom 3)] (+ @c 1))").unwrap(), "4");
        lisp.eval("(defn mk [n@Int] (typed-atom n Int))").unwrap();
        assert_eq!(itype(&mut lisp, "(mk 9)"), "Atom<Int>^Boxed");
        assert_eq!(lisp.eval("(+ @(mk 9) 1)").unwrap(), "10");
        // `(Atom Any)` may be written out and is the dynamic cell.
        assert_eq!(lisp.eval(r#"(let [d (atom 1)@(Atom Any)] (reset! d "s") @d)"#).unwrap(), "s");
    }

    #[test]
    fn a_read_site_annotation_types_one_deref_of_a_dynamic_atom() {
        let mut lisp = new_bare();
        lisp.eval("(def s (atom 1))").unwrap();
        assert_eq!(lisp.eval("(let [g@Int @s] (+ g 1))").unwrap(), "2");
        assert_eq!(lisp.eval("(+ @s@Int 1)").unwrap(), "2");
        lisp.eval(r#"(reset! s "x")"#).unwrap();
        assert!(lisp.eval("(+ @s@Int 1)").is_err());
    }
    // ===== Atom diagnostics and protocol dispatch =====

    #[test]
    fn an_atom_used_as_a_condition_warns_that_it_is_always_truthy() {
        let mut lisp = new_bare();
        lisp.eval("(def a (atom nil))").unwrap();
        lisp.take_warnings();
        assert_eq!(lisp.eval("(if a 1 2)").unwrap(), "1");
        let warns = lisp.take_warnings();
        assert!(warns.iter().any(|w| w.contains("always truthy") && w.contains("@a")), "{warns:?}");
        // The deref'd spelling asks the question the author meant, quietly.
        assert_eq!(lisp.eval("(if @a 1 2)").unwrap(), "2");
        assert_eq!(lisp.take_warnings(), Vec::<String>::new());
    }

    #[test]
    fn an_atom_used_as_an_operand_is_told_to_deref() {
        let mut lisp = new_lisp();
        lisp.eval("(def a (atom 1))").unwrap();
        let err = lisp.eval("(+ a 1)").unwrap_err().to_string();
        assert!(err.contains("no method") && err.contains("deref it with `@`"), "{err}");
        let err = lisp.eval("(count a)").unwrap_err().to_string();
        assert!(err.contains("deref it with `@`"), "{err}");
        // No hint where no atom is involved.
        let err = lisp.eval(r#"(+ "s" 1)"#).unwrap_err().to_string();
        assert!(!err.contains("deref"), "{err}");
    }

    #[test]
    fn an_atom_returned_from_a_macro_is_a_clean_error() {
        let mut lisp = new_bare();
        lisp.eval("(defmacro leak [] (atom 1))").unwrap();
        let err = lisp.eval("(leak)").unwrap_err().to_string();
        assert!(err.contains("a macro returned an atom"), "{err}");
        assert_eq!(lisp.eval("(+ 1 2)").unwrap(), "3");
    }

    #[test]
    fn a_protocol_can_be_extended_to_atoms() {
        let mut lisp = new_lisp();
        lisp.eval("(defprotocol Peek (peek [x]))").unwrap();
        lisp.eval("(extend-type Atom Peek (peek [x] (deref x)))").unwrap();
        lisp.eval("(def a (atom 1))").unwrap();
        assert_eq!(lisp.eval("(peek a)").unwrap(), "1");
        assert_eq!(lisp.eval("(peek (typed-atom 4 Int))").unwrap(), "4");
        assert_eq!(lisp.eval("(satisfies? Peek a)").unwrap(), "true");
        assert_eq!(lisp.eval("(satisfies? Peek 5)").unwrap(), "false");
        assert_eq!(lisp.eval("(map peek (list (atom 7) (atom 8)))").unwrap(), "(7 8)");
    }

    #[test]
    fn bit_operators_answer_known_values() {
        assert_result("(bit-and 12 10)", "8");
        assert_result("(bit-or 12 10)", "14");
        assert_result("(bit-xor 12 10)", "6");
        assert_result("(bit-not 0)", "-1");
        assert_result("(bit-not -1)", "0");
        assert_result("(bit-and -1 255)", "255");
        assert_result("(bit-or -256 255)", "-1");
        assert_result("(bit-xor -1 -1)", "0");
        assert_result("(bit-shift-left 1 10)", "1024");
        assert_result("(bit-shift-left -1 1)", "-2");
        assert_result("(bit-shift-right -8 1)", "-4");
        assert_result("(bit-shift-right 8 1)", "4");
        assert_result("(unsigned-bit-shift-right -8 1)", "9223372036854775804");
        assert_result("(unsigned-bit-shift-right -1 63)", "1");
        assert_result("(bit-count 0)", "0");
        assert_result("(bit-count 255)", "8");
        assert_result("(bit-count -1)", "64");
    }

    #[test]
    fn a_shift_count_is_taken_modulo_64() {
        let mut lisp = new_bare();
        lisp.eval("(def shl (fn [x n] (bit-shift-left x n)))").unwrap();
        lisp.eval("(def shr (fn [x n] (bit-shift-right x n)))").unwrap();
        lisp.eval("(def ushr (fn [x n] (unsigned-bit-shift-right x n)))").unwrap();
        for (count, shl, shr, ushr) in [
            (0, "1", "-8", "-8"),
            (63, "-9223372036854775808", "-1", "1"),
            (64, "1", "-8", "-8"),
            (65, "2", "-4", "9223372036854775804"),
            (-1, "-9223372036854775808", "-1", "1"),
        ] {
            assert_eq!(lisp.eval(&format!("(shl 1 {count})")).unwrap(), shl, "shl by {count}");
            assert_eq!(lisp.eval(&format!("(shr -8 {count})")).unwrap(), shr, "shr by {count}");
            assert_eq!(lisp.eval(&format!("(ushr -8 {count})")).unwrap(), ushr, "ushr by {count}");
            assert_eq!(lisp.eval(&format!("(bit-shift-left 1 {count})")).unwrap(), shl, "literal shl by {count}");
        }
    }

    #[test]
    fn nary_bit_operators_fold_left() {
        assert_result("(bit-and 12 10 6)", "0");
        assert_result("(bit-or 1 2 4 8)", "15");
        assert_result("(bit-xor 1 3 7)", "5");
        assert!(new_bare().eval("(bit-and 1)").is_err());
        assert!(new_bare().eval("(bit-not 1 2)").is_err());
        assert!(new_bare().eval("(bit-shift-left 1 2 3)").is_err());
    }

    #[test]
    fn bit_operators_are_first_class_values() {
        let mut lisp = new_lisp();
        assert_eq!(lisp.eval("(reduce bit-or 0 (list 1 2 4))").unwrap(), "7");
        assert_eq!(lisp.eval("(map bit-not (list 0 1))").unwrap(), "(-1 -2)");
        assert_eq!(lisp.eval("(map bit-count (list 0 7 255))").unwrap(), "(0 3 8)");
    }

    #[test]
    fn bit_operators_infer_a_native_int() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(get (inferred-type (bit-xor 1 2)) :type)").unwrap(), "Int");
        assert_eq!(lisp.eval("(get (inferred-type (bit-xor 1 2)) :rep)").unwrap(), ":Native");
        assert_eq!(lisp.eval("(get (inferred-type (bit-count 1)) :rep)").unwrap(), ":Native");
        assert_eq!(lisp.eval("(get (inferred-type (bit-shift-left 1 2)) :rep)").unwrap(), ":Native");
    }

    #[test]
    fn hexadecimal_literals_and_bit_operators_compute_splitmix64() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("0xff").unwrap(), "255");
        assert_eq!(lisp.eval("0xffffffffffffffff").unwrap(), "-1");
        assert!(lisp.eval("0x12345678901234567").is_err());
        lisp.eval("(def mix64 (fn [z@Int]
            (let [z (* (bit-xor z (unsigned-bit-shift-right z 30)) 0xbf58476d1ce4e5b9)
                  z (* (bit-xor z (unsigned-bit-shift-right z 27)) 0x94d049bb133111eb)]
              (bit-xor z (unsigned-bit-shift-right z 31)))))").unwrap();
        // SplitMix64 from seed 0: 0xe220a8397b1dcdaf, 0x6e789e6aa1b965f4.
        assert_eq!(lisp.eval("(= (mix64 0x9e3779b97f4a7c15) 0xe220a8397b1dcdaf)").unwrap(), "true");
        assert_eq!(lisp.eval("(= (mix64 (* 2 0x9e3779b97f4a7c15)) 0x6e789e6aa1b965f4)").unwrap(), "true");
        assert_eq!(lisp.eval("(get (inferred-type (mix64 1)) :rep)").unwrap(), ":Native");
    }

    #[test]
    fn a_bit_operator_rejects_a_non_int_operand() {
        let message = |source: &str| new_bare().eval(source).unwrap_err().to_string();
        assert!(message("(bit-and 1.5 2)").contains("no method 'core/bit-and' for (Float, Int)"), "{}", message("(bit-and 1.5 2)"));
        assert!(message(r#"(bit-not "a")"#).contains("no method 'core/bit-not' for (String)"), "{}", message(r#"(bit-not "a")"#));
        assert!(message("(bit-shift-left 1 2.0)").contains("no method 'core/bit-shift-left' for (Int, Float)"));
        assert!(message(r#"((fn [x y] (bit-xor x y)) 6 "a")"#).contains("no method 'core/bit-xor' for (Int, String)"));
        let mut lisp = new_bare();
        lisp.eval(r#"(def xs (list 3 "a"))"#).unwrap();
        lisp.eval("(def band (fn [x y] (bit-and x y)))").unwrap();
        assert_eq!(lisp.eval("(band 6 (first xs))").unwrap(), "2");
        assert!(lisp.eval("(band 6 (first (rest xs)))").is_err());
        assert_eq!(lisp.eval("(band 6 3)").unwrap(), "2");
    }

    #[test]
    fn bit_operators_interpreter_parity() {
        let mut lisp = Tantalisp::new_without_prelude(DEBUG_MODE, true, false).expect("Failed Tantalisp::new_without_prelude");
        for (source, expected) in [
            ("(bit-and 12 10 6)", "0"), ("(bit-or 12 10)", "14"), ("(bit-xor 12 10)", "6"),
            ("(bit-not 0)", "-1"), ("(bit-count -1)", "64"),
            ("(bit-shift-left 1 64)", "1"), ("(bit-shift-left 1 65)", "2"),
            ("(bit-shift-right -8 1)", "-4"), ("(unsigned-bit-shift-right -8 65)", "9223372036854775804"),
            ("0xffffffffffffffff", "-1"),
        ] {
            assert_eq!(lisp.eval(source).unwrap(), expected, "\n  source: {}", source);
        }
        assert!(lisp.eval("(bit-and 1.5 2)").is_err());
        assert!(lisp.eval("(bit-and 1)").is_err());
    }

    #[test]
    fn single_bit_helpers_from_the_prelude() {
        let keep = ["defn", "bit-and-not", "bit-set", "bit-clear", "bit-flip", "bit-test"];
        let mut lisp = Tantalisp::new_with_prelude_subset(DEBUG_MODE, false, false, &keep).expect("Tantalisp init failed");
        assert_eq!(lisp.eval("(bit-and-not 15 5)").unwrap(), "10");
        assert_eq!(lisp.eval("(bit-set 8 0)").unwrap(), "9");
        assert_eq!(lisp.eval("(bit-set 0 63)").unwrap(), "-9223372036854775808");
        assert_eq!(lisp.eval("(bit-clear 15 0)").unwrap(), "14");
        assert_eq!(lisp.eval("(bit-flip 5 0)").unwrap(), "4");
        assert_eq!(lisp.eval("(bit-flip 4 0)").unwrap(), "5");
        assert_eq!(lisp.eval("(bit-test 5 2)").unwrap(), "true");
        assert_eq!(lisp.eval("(bit-test 5 1)").unwrap(), "false");
        assert_eq!(lisp.eval("(bit-test -1 63)").unwrap(), "true");
    }

    #[test]
    fn double_and_long_convert_between_int_and_float() {
        assert_result("(double 3)", "3.0");
        assert_result("(double 3.5)", "3.5");
        assert_result("(float 2)", "2.0");
        assert_result("(long 3.7)", "3");
        assert_result("(long -3.7)", "-3");
        assert_result("(int 4.9)", "4");
        assert_result("(long 5)", "5");
        // An Int above 2^53 survives `long` exactly.
        assert_result("(long 9007199254740993)", "9007199254740993");
        assert_result("(+ (double 1) 0.5)", "1.5");
        assert_result("(bit-and (long 7.9) 3)", "3");
    }

    #[test]
    fn long_saturates_out_of_range_and_answers_zero_for_nan() {
        assert_result("(long 1.0e30)", "9223372036854775807");
        assert_result("(long -1.0e30)", "-9223372036854775808");
        assert_result("(long (/ 0.0 0.0))", "0");
        let mut lisp = new_bare();
        lisp.eval("(def l (fn [x] (long x)))").unwrap();
        assert_eq!(lisp.eval("(l 1.0e30)").unwrap(), "9223372036854775807");
        assert_eq!(lisp.eval("(l (/ 0.0 0.0))").unwrap(), "0");
    }

    #[test]
    fn double_and_long_infer_native_results() {
        let mut lisp = new_bare();
        assert_eq!(lisp.eval("(get (inferred-type (double 3)) :type)").unwrap(), "Float");
        assert_eq!(lisp.eval("(get (inferred-type (double 3)) :rep)").unwrap(), ":Native");
        assert_eq!(lisp.eval("(get (inferred-type (long 3.7)) :type)").unwrap(), "Int");
        assert_eq!(lisp.eval("(get (inferred-type (long 3.7)) :rep)").unwrap(), ":Native");
    }

    #[test]
    fn double_and_long_on_a_value_of_unknown_type() {
        let mut lisp = new_lisp();
        lisp.eval(r#"(def xs (list 1 2.5 "a"))"#).unwrap();
        lisp.eval("(def d (fn [x] (double x)))").unwrap();
        lisp.eval("(def l (fn [x] (long x)))").unwrap();
        assert_eq!(lisp.eval("(d (first xs))").unwrap(), "1.0");
        assert_eq!(lisp.eval("(d (first (rest xs)))").unwrap(), "2.5");
        assert_eq!(lisp.eval("(l (first xs))").unwrap(), "1");
        assert_eq!(lisp.eval("(l (first (rest xs)))").unwrap(), "2");
        assert_eq!(lisp.eval("(map double (list 1 2))").unwrap(), "(1.0 2.0)");
        assert_eq!(lisp.eval("(map long (list 1.5 2 -2.5))").unwrap(), "(1 2 -2)");
    }

    #[test]
    fn double_and_long_reject_a_non_number() {
        let message = |source: &str| new_bare().eval(source).unwrap_err().to_string();
        assert!(message(r#"(double "a")"#).contains("no method 'core/double' for (String)"), "{}", message(r#"(double "a")"#));
        assert!(message(r#"(long "a")"#).contains("no method 'core/long' for (String)"), "{}", message(r#"(long "a")"#));
        assert!(new_bare().eval("(double 1 2)").is_err());
        assert!(new_bare().eval("(long nil)").is_err());
    }

    #[test]
    fn double_and_long_interpreter_parity() {
        let mut lisp = Tantalisp::new_without_prelude(DEBUG_MODE, true, false).expect("Failed Tantalisp::new_without_prelude");
        for (source, expected) in [
            ("(double 3)", "3.0"), ("(float 2)", "2.0"), ("(double 3.5)", "3.5"),
            ("(long 3.7)", "3"), ("(long -3.7)", "-3"), ("(int 4.9)", "4"), ("(long 5)", "5"),
            ("(long 1.0e30)", "9223372036854775807"),
        ] {
            assert_eq!(lisp.eval(source).unwrap(), expected, "\n  source: {}", source);
        }
        assert!(lisp.eval(r#"(double "a")"#).is_err());
    }

    // ===== Lazy sequences: what holds a reference (lazy-seqs.md §7, §11; gate 17) =====
    //
    // Here, not in tests/lazy_*.rs, because `global_refcount` is crate-private.
    // These fail until the lazy-seq phases land (docs/lazy-seqs-test-plan.md).

    #[test]
    fn lazy_seq_releases_its_thunk_once_realized() {
        // Gate 17: "After (first s), a string captured by s's body has the
        // refcount it had before s was created". Clojure's `fn = null`,
        // Lean's closure release: a realized cell holds its value and
        // nothing of its producer.
        let mut lisp = new_full_lisp();
        lisp.eval(r#"(def big (str "a" "b"))"#).unwrap();
        let s0 = lisp.global_refcount("big").unwrap();
        lisp.eval("(def s (let [x big] (lazy-seq (list (count x)))))").unwrap();
        assert_eq!(lisp.global_refcount("big").unwrap(), s0 + 1, "the pending thunk captures x");
        assert_eq!(lisp.eval("(first s)").unwrap(), "2");
        assert_eq!(lisp.global_refcount("big").unwrap(), s0, "the realized cell still holds its thunk");
        for form in ["(first s)", "(rest s)", "(empty? s)", "(count s)", "(into [] s)", "(realized? s)", "(str s)"] {
            lisp.eval(form).unwrap();
            assert_eq!(lisp.global_refcount("big").unwrap(), s0, "{form} moved big's refcount");
        }
    }

    #[test]
    fn lazy_seq_holds_what_its_value_holds_until_it_is_dropped() {
        // Gate 17's positive control: the same shape, but the realized VALUE
        // retains the string, so the count must stay up. If this reads s0 the
        // probe is not seeing references at all.
        let mut lisp = new_full_lisp();
        lisp.eval(r#"(def big (str "a" "b"))"#).unwrap();
        let s0 = lisp.global_refcount("big").unwrap();
        lisp.eval("(def s (let [x big] (lazy-seq (list x))))").unwrap();
        assert_eq!(lisp.global_refcount("big").unwrap(), s0 + 1);
        assert_eq!(lisp.eval("(count (first s))").unwrap(), "2");
        assert_eq!(lisp.global_refcount("big").unwrap(), s0 + 1, "the realized list holds the string");
        lisp.eval("(def s nil)").unwrap();
        assert_eq!(lisp.global_refcount("big").unwrap(), s0, "dropping the cell releases what it realized");
    }

    #[test]
    fn a_pending_lazy_seq_that_is_dropped_releases_its_captures() {
        let mut lisp = new_full_lisp();
        lisp.eval(r#"(def big (str "a" "b"))"#).unwrap();
        let s0 = lisp.global_refcount("big").unwrap();
        lisp.eval("(def s (let [x big] (lazy-seq (list x))))").unwrap();
        assert_eq!(lisp.global_refcount("big").unwrap(), s0 + 1);
        lisp.eval("(def s nil)").unwrap();
        assert_eq!(lisp.global_refcount("big").unwrap(), s0, "a never-forced cell leaked its thunk");
    }

    #[test]
    fn every_cell_of_a_cached_view_releases_its_producer() {
        // The cells `lazy-value` makes (§7, "the cached form") are lazy-seqs
        // too: once the chain is realized to its end, nothing of the view or
        // of the function it held is left alive.
        let mut lisp = new_full_lisp();
        lisp.eval(r#"(def big (str "a" "b"))"#).unwrap();
        let s0 = lisp.global_refcount("big").unwrap();
        lisp.eval("(def s (let [x big] (lazy-seq (map (fn [e] (+ e (count x))) (lazy (list 1 2 3))))))").unwrap();
        assert_eq!(lisp.global_refcount("big").unwrap(), s0 + 1);
        assert_eq!(lisp.eval("(first s)").unwrap(), "3");
        assert_eq!(lisp.global_refcount("big").unwrap(), s0 + 1, "the unrealized tail still needs the function");
        assert_eq!(lisp.eval("(into [] s)").unwrap(), "[3 4 5]");
        assert_eq!(lisp.eval("(empty? (rest (rest (rest s))))").unwrap(), "true");
        assert_eq!(lisp.global_refcount("big").unwrap(), s0, "a fully realized chain still holds its view");
    }

    #[test]
    fn a_view_holds_its_function_and_source_and_nothing_it_produced() {
        // §11 "Views retain nothing": traversing a view, any number of times
        // and by any consumer, neither leaks nor drops a reference.
        let mut lisp = new_full_lisp();
        lisp.eval(r#"(def big (str "a" "b"))"#).unwrap();
        lisp.eval(r#"(def src (list (str "c" "d") (str "e" "f")))"#).unwrap();
        let s0 = lisp.global_refcount("big").unwrap();
        lisp.eval("(def v (let [x big] (map (fn [e] (str e x)) (lazy src))))").unwrap();
        assert_eq!(lisp.global_refcount("big").unwrap(), s0 + 1, "the view's function captures x");
        for form in ["(first v)", "(rest v)", "(count v)", "(into [] v)", "(reduce (fn [a e] (+ a (count e))) 0 v)",
                     "(str v)", "(doall v)", "(first (rest v))", "(= v v)", "(into [] (filter string? v))",
                     "(into [] (take 1 v))", "(last v)", "(seq v)", "(empty? v)"] {
            for _ in 0..3 {
                lisp.eval(form).unwrap();
            }
            assert_eq!(lisp.global_refcount("big").unwrap(), s0 + 1, "{form} moved big's refcount");
        }
        lisp.eval("(def v nil)").unwrap();
        assert_eq!(lisp.global_refcount("big").unwrap(), s0, "dropping the view releases its function");
    }

    #[test]
    fn reduced_is_checked_only_where_the_accumulator_can_be_one() {
        let mut lisp = new_lisp();
        // decided during inference for a value that cannot be a Reduced
        assert_eq!(lisp.eval("(get (inferred-type (reduced? 5)) :type)").unwrap(), "Bool");
        for (form, want) in [
            ("(reduced? 5)", "false"), ("(reduced? (list 1))", "false"), ("(reduced? nil)", "false"),
            ("(reduced? (reduced 5))", "true"), ("(reduced? (reduced nil))", "true"),
            ("(unreduced (reduced 5))", "5"), ("(unreduced 5)", "5"),
            // an untyped value takes the runtime test
            ("(reduced? (first (list (reduced 1) 2)))", "true"),
            ("(reduced? (first (rest (list (reduced 1) 2))))", "false"),
            // another record is not a Reduced
            ("(do (deftype Box1 [val]) (reduced? (Box1. 1)))", "false"),
        ] {
            assert_eq!(lisp.eval(form).unwrap(), want, "{form}");
        }
        // a typed reduce keeps its number; one that can stop still answers the value
        assert_eq!(lisp.eval("(get (inferred-type (reduce + 0 (list 1 2 3))) :type)").unwrap(), "Int");
        assert_eq!(lisp.eval("(get (inferred-type (reduce + 0.5 [1.5 2.5])) :type)").unwrap(), "Float");
        assert_eq!(lisp.eval("(reduce (fn [a x] (if (> x 2) (reduced a) (+ a x))) 0 (list 1 2 3 4))").unwrap(), "3");
        assert_eq!(lisp.eval("(reduce (fn [a x] (if (> x 2) (reduced a) (+ a x))) 0 [1 2 3 4])").unwrap(), "3");
        assert_eq!(lisp.eval("(reduce (fn [a x] (reduced :stop)) 0 \"ab\")").unwrap(), ":stop");
    }

    #[test]
    fn def_arities_sends_a_direct_call_to_the_function_for_its_argument_count() {
        let mut lisp = new_lisp();
        lisp.eval("(deftype A0 [x])").unwrap();
        lisp.eval("(deftype A1 [x])").unwrap();
        lisp.eval("(defn mk0 [] (A0. 0))").unwrap();
        lisp.eval("(defn mk1 [n] (A1. n))").unwrap();
        lisp.eval("(defn mk [& args] (if (empty? args) (mk0) (mk1 (first args))))").unwrap();
        lisp.eval("(def-arities mk mk0 mk1)").unwrap();
        // each arity keeps its own static type
        assert_eq!(lisp.eval("(get (inferred-type (mk)) :type)").unwrap(), "A0");
        assert_eq!(lisp.eval("(get (inferred-type (mk 5)) :type)").unwrap(), "A1");
        // an argument count with no entry is the variadic function
        assert_eq!(lisp.eval("(type (mk 1 2))").unwrap(), ":A1");
        // as a value it is the variadic function
        assert_eq!(lisp.eval("(type ((fn [f] (f)) mk))").unwrap(), ":A0");
        // a local of the same name is not rewritten
        assert_eq!(lisp.eval("(let [mk (fn [x] :local)] (mk 1))").unwrap(), ":local");
        // redefining the name drops its table
        lisp.eval("(defn mk [& args] :redefined)").unwrap();
        assert_eq!(lisp.eval("(mk 5)").unwrap(), ":redefined");
        // every entry must be a fixed-arity function, one per argument count
        let err = lisp.eval("(def-arities mk mk0 mk0)").unwrap_err().to_string();
        assert!(err.contains("two functions take 0"), "{err}");
        let err = lisp.eval("(def-arities mk mk)").unwrap_err().to_string();
        assert!(err.contains("not a fixed-arity function"), "{err}");
    }

    #[test]
    fn a_top_level_form_reads_a_global_at_the_type_its_def_was_found_to_hold() {
        let mut lisp = new_lisp();
        lisp.eval("(def ys (range 3))").unwrap();
        assert_eq!(lisp.eval("(get (inferred-type ys) :type)").unwrap(), "Range");
        assert_eq!(lisp.eval("(get (inferred-type (first ys)) :type)").unwrap(), "Int");
        // a function reads it untyped, so it survives a redefinition
        lisp.eval("(defn head [] (first ys))").unwrap();
        assert_eq!(lisp.eval("(head)").unwrap(), "0");
        lisp.eval("(def ys (list 7 8))").unwrap();
        assert_eq!(lisp.eval("(head)").unwrap(), "7");
        assert_eq!(lisp.eval("(get (inferred-type ys) :type)").unwrap(), "List<Int>");
        lisp.eval("(def ys (range 5 9))").unwrap();
        assert_eq!(lisp.eval("(head)").unwrap(), "5");
        assert_eq!(lisp.eval("(get (inferred-type ys) :type)").unwrap(), "Range");
        // a def that traps leaves the global, and what is known of it, alone
        assert!(lisp.eval("(def ys (map inc (first (list))))").is_err());
        assert_eq!(lisp.eval("(first ys)").unwrap(), "5");
        // a global also defined inside a function body is never typed this way
        lisp.eval("(def zs (range 2))").unwrap();
        lisp.eval("(defn reset-zs [] (def zs (list :a)))").unwrap();
        lisp.eval("(def zs (range 2))").unwrap();
        assert_eq!(lisp.eval("(get (inferred-type zs) :type)").unwrap(), "Any");
        lisp.eval("(reset-zs)").unwrap();
        assert_eq!(lisp.eval("(first zs)").unwrap(), ":a");
    }

    #[test]
    fn a_record_constructor_called_with_untyped_arguments_still_answers_its_record() {
        let mut lisp = new_lisp();
        lisp.eval("(deftype Pair [a b])").unwrap();
        lisp.eval("(deftype Holder [p])").unwrap();
        lisp.eval("(defn swap-pair [h] (Pair. (.b (.p h)) (.a (.p h))))").unwrap();
        assert_eq!(lisp.eval("(get (inferred-type (swap-pair (Holder. (Pair. 1 2)))) :type)").unwrap(), "Pair");
        assert_eq!(lisp.eval("(.a (swap-pair (Holder. (Pair. 1 2))))").unwrap(), "2");
    }

    #[test]
    fn a_call_chain_that_nearly_fills_the_stack_is_a_trap_and_the_session_goes_on() {
        let mut lisp = new_lisp();
        lisp.eval("(deftype Wrap [inner])").unwrap();
        lisp.eval("(extend-type Wrap (Seq Any) (first [w] (first (.inner w))) (rest [w] w) (empty? [w] false))").unwrap();
        lisp.eval("(defn wrap-n [n@Int acc] (if (> n 0) (recur (- n 1) (Wrap. acc)) acc))").unwrap();
        assert_eq!(lisp.eval("(first (wrap-n 300 (list 7)))").unwrap(), "7");
        let err = lisp.eval("(first (wrap-n 500000 (list 7)))").unwrap_err().to_string();
        assert!(err.contains("stack depth exceeded") && err.contains("doall"), "{err}");
        assert_eq!(lisp.eval("(first (wrap-n 300 (list 7)))").unwrap(), "7");
    }

    #[test]
    fn comparing_a_seq_record_leaves_its_elements_refcounts_unchanged() {
        let mut lisp = new_lisp();
        lisp.eval("(def k (str \"a\" \"b\"))").unwrap();
        lisp.eval("(def v [k k])").unwrap();
        let k0 = lisp.global_refcount("k").unwrap();
        for (form, expected) in [
            ("(= (seq v) (list k k))", "true"),
            ("(= (list k k) (seq v))", "true"),
            ("(= (seq v) (seq v))", "true"),
            ("(= (seq v) v)", "true"),
            ("(= (list k k) v)", "true"),
            ("(= (seq v) (list k))", "false"),
            ("(= (cons k (seq v)) (list k k))", "false"),
            ("(= (cons k (seq v)) [k k k])", "true"),
        ] {
            assert_eq!(lisp.eval(form).unwrap(), expected, "{form}");
            assert_eq!(lisp.global_refcount("k").unwrap(), k0, "{form} moved k's refcount");
        }
    }

    #[test]
    fn a_cons_record_holds_its_head_and_tail_once() {
        // P2 (§8): the new `Cons` path through `cons`, for a typed tail and
        // for the runtime choice on an `Any` tail.
        let mut lisp = new_full_lisp();
        lisp.eval(r#"(def h (str "a" "b"))"#).unwrap();
        lisp.eval("(def tail [1 2 3])").unwrap();
        let h0 = lisp.global_refcount("h").unwrap();
        let t0 = lisp.global_refcount("tail").unwrap();
        lisp.eval("(def c (cons h (seq tail)))").unwrap();
        assert_eq!(lisp.global_refcount("h").unwrap(), h0 + 1);
        assert_eq!(lisp.global_refcount("tail").unwrap(), t0 + 1);
        for form in ["(first c)", "(rest c)", "(count c)", "(into [] c)", "(str c)", "(empty? c)", "(= c c)",
                     "(first (cons h tail))", "(count (cons h (seq tail)))", "((fn [x t] (count (cons x t))) h tail)"] {
            for _ in 0..3 {
                lisp.eval(form).unwrap();
            }
            assert_eq!(lisp.global_refcount("h").unwrap(), h0 + 1, "{form} moved h's refcount");
            assert_eq!(lisp.global_refcount("tail").unwrap(), t0 + 1, "{form} moved tail's refcount");
        }
        lisp.eval("(def c nil)").unwrap();
        assert_eq!(lisp.global_refcount("h").unwrap(), h0);
        assert_eq!(lisp.global_refcount("tail").unwrap(), t0);
    }
}
