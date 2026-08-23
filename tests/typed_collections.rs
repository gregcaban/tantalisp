//! End-to-end tests for typed collections (M4) through the REAL binary, with
//! the prelude loaded.
//!
//! WHY A SUBPROCESS: see `tests/common/mod.rs` — an element type that codegen
//! cannot honor shows up as a misread pointer or a refcount panic across the
//! FFI boundary, which aborts rather than unwinds.
//!
//! WHY SEPARATE FROM THE UNIT SUITE: element types only start flowing through
//! the prelude once `range`/`reverse`/`filter`'s recursive return types
//! fixpoint. The unit tests build their own recursion; these run the real
//! prelude, which is where a regression would actually bite a user.
//!
//! Run with:
//!     cargo test --test typed_collections -- --test-threads=1

mod common;
use common::assert_evals;

// ============================================================================
// The cascade: a typed collection reaching a named function through a HOF.
// ============================================================================

#[test]
fn map_named_fn_over_range() {
    // The headline case. `range` must fixpoint to `List<Int>` for `inc` to be
    // specialized unboxed; the VALUES are what this asserts, so a regression in
    // either direction (no element type, or a wrong one) fails here.
    assert_evals(
        "(do (def inc (fn [x] (+ x 1))) (map inc (range 5)))",
        "(1 2 3 4 5)",
    );
}

#[test]
fn sum_of_mapped_range() {
    assert_evals("(do (def inc (fn [x] (+ x 1))) (sum (map inc (range 100))))", "5050");
}

#[test]
fn filter_then_count_over_range() {
    assert_evals("(count (filter (fn [x] (> x 2)) (range 10)))", "7");
}

#[test]
fn reduce_over_typed_list_keeps_float_accumulator() {
    // The numeric-tower case must not regress now that the list carries an
    // element type: `List<Float>` with a Float acc stays Float.
    assert_evals("(reduce + 0.0 (list 1.5 2.5))", "4.0");
}

#[test]
fn prelude_sequence_builders_keep_their_elements() {
    assert_evals("(reverse (list 1 2 3))", "(3 2 1)");
    assert_evals("(take 3 (range 10))", "(0 1 2)");
    assert_evals("(drop 8 (range 10))", "(8 9)");
    assert_evals("(append (list 1 2) (list 3))", "(1 2 3)");
}

// ============================================================================
// Shapes that must survive the element type, not just tolerate it.
// ============================================================================

#[test]
fn matrix_rows_keep_their_element_type() {
    // Depth 2 — the deepest nesting the type cap preserves, and the one real
    // numeric code needs.
    assert_evals("(first (first [[1.5 2.5] [3.5 4.5]]))", "1.5");
    assert_evals("(sum (first [[1 2 3] [4]]))", "6");
    assert_evals("(map (fn [row] (sum row)) (list (list 1 2) (list 3 4)))", "(3 7)");
}

#[test]
fn heterogeneous_collections_still_run() {
    // A union element must not be mistaken for a single tag anywhere.
    assert_evals(r#"(count (list 1 "s" true))"#, "3");
    assert_evals(r#"(first (list 1 "s"))"#, "1");
}

#[test]
fn empty_and_mixed_sequences_compose() {
    // Bottom-as-element is join's identity — an empty collection must absorb
    // into a typed one rather than erasing it or crashing.
    assert_evals("(count (concat '() (list 1 2)))", "2");
    assert_evals("(sum (concat (list 1 2) '()))", "3");
    assert_evals("(count (map (fn [x] x) '()))", "0");
    // An empty LIST since phase 2, not nil — `'()` is a value now.
    assert_evals("(reverse '())", "()");
}

#[test]
fn element_read_of_empty_sequence_traps() {
    // `first` is partial and says so by DIVERGING, not by widening its type
    // (partial-operations-and-optional-types.md §3.1) — so an empty read is
    // an error at the read, and the defaulted arity is how you ask for nil.
    // `run_with_stderr`, not `assert_evals`: a trap exits 1 with the message
    // on stderr, and the harness's success check cannot tell that from a
    // SIGSEGV — which is the whole reason these tests run out-of-process.
    let (code, _out, err) = common::run_with_stderr("(first '())");
    assert_eq!(code, Some(1), "a trap must EXIT cleanly, not crash: {err}");
    assert!(err.contains("first: empty collection"), "{err}");
    assert_evals("(first '() nil)", "nil");
    assert_evals("(first (rest (list 1)) nil)", "nil");
}
