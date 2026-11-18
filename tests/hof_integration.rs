//! End-to-end tests for higher-order function compositions through the REAL
//! binary (prelude loaded), exercising the full parse → macro-expand → IR →
//! RefCountOptimizer → codegen → JIT → runtime path the REPL uses.
//!
//! WHY A SUBPROCESS (not in-process `Tantalisp::eval`):
//! A refcount bug surfaces as a `panic!` inside `free_lisp_val`, which runs
//! across the `extern "C"` FFI boundary. Panicking there is a NON-UNWINDING
//! abort — it cannot be caught with `catch_unwind`. An in-process test that
//! triggers it would abort the entire test binary, taking every other test
//! down with it. Running the built binary in a child process contains the
//! crash to a single failed assertion.
//!
//! This file exists because the unit suite was green while the REPL segfaulted:
//! the unit tests never ran these prelude HOF compositions end-to-end.
//!
//! Run with:
//!     cargo test --test hof_integration -- --test-threads=1

mod common;
use common::{assert_evals, assert_no_crash};

// ============================================================================
// Working HOF compositions — regression guards for the category 1-2 RC fix.
// If a future change reintroduces a use-after-free here, these go red (one
// failed test) instead of the REPL silently crashing.
// ============================================================================

#[test]
fn map_increment_over_list() {
    assert_evals("(map (fn [x] (+ x 1)) (list 1 2 3))", "(2 3 4)");
}

#[test]
fn map_producing_vectors() {
    assert_evals("(map (fn [x] [x (+ x 1)]) (range 3))", "([0 1] [1 2] [2 3])");
}

#[test]
fn filter_over_list() {
    assert_evals("(filter (fn [x] (> x 2)) (list 1 2 3 4))", "(3 4)");
}

#[test]
fn reduce_sum() {
    assert_evals("(reduce (fn [acc x] (+ acc x)) 0 (list 1 2 3 4))", "10");
}

#[test]
fn reduce_build_list_with_cons() {
    assert_evals("(reduce (fn [acc x] (cons x acc)) (quote ()) (list 1 2 3))", "(3 2 1)");
}

#[test]
fn mapcat_over_lists() {
    // mapcat = reduce + append; the appended list comes from a CALL `(f x)`.
    assert_evals(
        "(do (def mapcat (fn [f coll] (reduce (fn [acc x] (append acc (f x))) (quote ()) coll))) \
             (mapcat (fn [x] (list x x)) (list 1 2 3)))",
        "(1 1 2 2 3 3)",
    );
}

#[test]
fn mapcat_producing_vectors_at_scale() {
    // The case that segfaulted at range 100 before the category 1-2 RC fix.
    // Run it at scale to shake out latent leaks/corruption that grow with
    // allocation count.
    assert_no_crash(
        "(do (def mapcat (fn [f coll] (reduce (fn [acc x] (append acc (f x))) (quote ()) coll))) \
             (mapcat (fn [x] [x (+ x 1)]) (range 200)))",
    );
}

// ============================================================================
// BUG #8 — reduce + inline (list x) panics in free_lisp_val.
//
// Distinct root from the runtime-RC double-decref (categories 1-2): here the
// appended list is built by an INLINE ListNew `(list x)` rather than returned
// from a call `(f x)`. Deterministic at all sizes. Likely the optimizer
// over-releasing a value whose ownership is threaded through `append`'s return.
//
// This is a subprocess test, so the crash fails ONE assertion rather than
// aborting the suite — it stays RED until #8 is fixed, by design.
// See docs/adr/0001-single-ownership-refcounting.md.
// ============================================================================

#[test]
fn reduce_append_inline_list_does_not_crash() {
    assert_no_crash("(reduce (fn [acc x] (append acc (list x))) (quote ()) (list 1 2 3))");
}

// Regression guard: a user-defined recursive function that calls `append`
// (which it reaches INDIRECTLY via load_global, so it's specialized at runtime)
// shares its borrowed `ys` into the result. If runtime-specialized clones don't
// run the RefCountOptimizer, the shared nil tail is double-freed (nondeterministic
// UAF — misaligned-pointer abort in debug). Run at scale to force it if it regresses.
#[test]
fn indirect_append_recursion_at_scale() {
    assert_evals(
        "(do (def build (fn [xs] (if (empty? xs) (quote ()) (append (list (first xs)) (build (rest xs)))))) \
             (count (build (range 100))))",
        "100",
    );
}

// ----------------------------------------------------------------------------
// Root-cause regression guards for #8: a borrowed param/capture handed OUT of a
// function (returned directly, or via a phi branch) must be retained, else the
// caller's release of the matching argument frees the still-aliased result.
// ----------------------------------------------------------------------------

#[test]
fn identity_returns_borrowed_param() {
    assert_evals("((fn [x] x) (list 7))", "(7)");
}

#[test]
fn returns_one_of_two_borrowed_params() {
    assert_evals("((fn [xs ys] ys) (list 1) (list 9))", "(9)");
}

#[test]
fn if_branch_returns_borrowed_value() {
    // The borrowed value flows out through a phi (the if-merge), not a direct return.
    assert_evals("(if false (list 1) (list 9))", "(9)");
}

// ----------------------------------------------------------------------------
// #9 — indirect-call ABI mismatch. A HOF (reduce) gets specialized with an
// unboxed `acc: i64`, but its combiner call stays INDIRECT (the combiner
// captures `f`, so it can't be DirectCall'd) and indirect dispatch always
// returns a boxed `ptr`. The recursive reduce call then feeds that boxed result
// into the `i64` acc slot → LLVM verification failure ("Call parameter type does
// not match function signature").
//
// Root cause: `normalize_call_args` (which would insert the Unbox at the call-arg
// site) ran BEFORE `apply_types` finalized the indirect-call result type, so it
// compared stale types and skipped the coercion. Fix: run normalize_call_args
// AFTER apply_types. See type_applicator.rs::rewrite_calls (note) / apply_all.
// ----------------------------------------------------------------------------

#[test]
fn sumf_higher_order_with_captured_combiner() {
    // The combiner `(fn [acc x] (+ acc (f x)))` captures `f`; reduce specializes
    // to acc:i64. Before the fix this failed LLVM verification.
    assert_evals(
        "(do (def sumf (fn [f coll] (reduce (fn [acc x] (+ acc (f x))) 0 coll))) \
             (sumf (fn [x] (* x 2)) (list 1 2 3)))",
        "12",
    );
}

#[test]
fn map_named_fn_after_respecialization() {
    // `inc` is defined, then called directly (re-specialized to i32 ABI), then
    // passed to `map` — the documented (map inc ...) indirect-ABI crash.
    assert_evals(
        "(do (def inc (fn [x] (+ x 1))) (inc 2) (map inc (range 5)))",
        "(1 2 3 4 5)",
    );
}

// ----------------------------------------------------------------------------
// Captured Int flowing into arithmetic THROUGH indirect dispatch. These would
// break if a `LoadCapture` result (always a boxed ptr at the LLVM level) were
// misread as an unboxed `i64`. They confirm captures stay boxed and consumers
// unbox — the invariant that let us delete the `emit_load_capture` TODO (a
// LoadCapture dest is structurally always BoxedLispVal; see emit_load_capture).
// ----------------------------------------------------------------------------

#[test]
fn map_over_capturing_closure_with_int_capture() {
    // `(scale 3)` captures factor=3 (Int), used in `(* x factor)`, mapped indirectly.
    assert_evals(
        "(do (def scale (fn [factor] (fn [x] (* x factor)))) (map (scale 3) (range 4)))",
        "(0 3 6 9)",
    );
}

#[test]
fn capturing_closure_passed_to_named_fn() {
    // The capturing closure `(adder 7)` is handed to a named fn that calls it.
    assert_evals(
        "(do (def apply-to-100 (fn [g] (g 100))) \
             (def adder (fn [n] (fn [x] (+ x n)))) \
             (apply-to-100 (adder 7)))",
        "107",
    );
}

#[test]
fn reduce_combiner_capturing_int() {
    // Combiner captures `k` (Int) and uses it in `(* k x)` — capture + indirect
    // combiner inside a reduce specialized to an unboxed acc (the sumf shape).
    assert_evals(
        "(do (def scaled-sum (fn [k coll] (reduce (fn [acc x] (+ acc (* k x))) 0 coll))) \
             (scaled-sum 10 (list 1 2 3)))",
        "60",
    );
}

#[test]
fn annotated_let_inside_a_lambda_keeps_the_lambdas_captures() {
    assert_evals(
        "(do (defn f [xs] (map (fn [i] (let [e@Int (nth xs i)] (+ e 1))) (range 2))) (f [1 2]))",
        "(2 3)",
    );
}

#[test]
fn annotated_let_binding_shadows_a_capture_inside_a_lambda() {
    assert_evals(
        "(do (defn f [xs e] (map (fn [i] (let [e@Int (nth xs i) k (+ e 1)] k)) (range 2))) (f [1 2] 100))",
        "(2 3)",
    );
}

#[test]
fn predicate_primops_pass_to_prelude_hofs() {
    assert_evals("(remove nil? (list 1 nil 2))", "(1 2)");
    assert_evals("(filter int? (list 1 \"a\" 2.5 3))", "(1 3)");
    assert_evals("(vals (reduce merge {} (list {:a 1} {:a 2})))", "(2)");
}

#[test]
fn partial_with_too_many_arguments_for_a_binary_function_is_an_error() {
    let (_, out, err) = common::run_with_stderr("((partial + 10 20) 5)");
    let all = format!("{out}{err}");
    assert!(all.contains("takes 2 argument(s), got 3"), "got: {all}");
    assert!(!out.contains("30"), "got: {out}");
    assert_evals("((partial + 10) 5)", "15");
}
