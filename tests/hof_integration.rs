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

use std::io::Write;
use std::process::{Command, Stdio};

/// Feed `expr` to the built tantalisp binary on stdin (prelude auto-loads in
/// JIT REPL mode) and return `(exited_cleanly, full_stdout)`.
fn run(expr: &str) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tantalisp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn tantalisp binary");

    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(expr.as_bytes())
        .expect("write expr to child stdin");

    let out = child.wait_with_output().expect("wait for child");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Assert the binary evaluated `expr` cleanly and printed `expected` somewhere
/// in its output. A crash (segfault / abort) fails here instead of aborting the
/// whole test binary.
fn assert_evals(expr: &str, expected: &str) {
    let (ok, out) = run(expr);
    assert!(ok, "tantalisp crashed evaluating `{expr}`\n--- stdout ---\n{out}");
    assert!(
        out.contains(expected),
        "evaluating `{expr}` did not produce `{expected}`\n--- stdout ---\n{out}"
    );
}

/// Assert the binary did not crash evaluating `expr` (output content unchecked).
fn assert_no_crash(expr: &str) {
    let (ok, out) = run(expr);
    assert!(ok, "tantalisp crashed evaluating `{expr}`\n--- stdout ---\n{out}");
}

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
