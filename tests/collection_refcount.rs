//! Refcount correctness for persistent collection updates (conj/assoc/push/
//! merge/dissoc) through the REAL binary.
//!
//! These exercise STRUCTURAL SHARING: a persistent update (`imbl::clone()` +
//! change) produces a new collection that shares most of its elements with the
//! source. Both collections reference those shared element pointers, so each
//! must hold its own reference — otherwise freeing both double-frees the shared
//! elements (a segfault / heap corruption).
//!
//! Tracked by ADR 0001 (Option B: RAII element ownership) and task #4. Several
//! of these are RED until that refactor lands — by design (subprocess-isolated,
//! so a crash is one failed assertion, not a suite abort).
//!
//! Run with:
//!     cargo test --test collection_refcount -- --test-threads=1

mod common;
use common::assert_evals;

// `conj` on a vector appends, creating a new vector that shares the source's
// elements. The shared inner list is co-owned by both vectors; both are dropped
// as temps here.
//
// NOTE: the deterministic refcount verification lives in runtime.rs unit tests
// (test_vector_push_shares_element_no_double_free) — these end-to-end checks
// confirm the shared element stays readable through the real compile/JIT path.

#[test]
fn conj_vector_count() {
    assert_evals("(count (conj [(list 1 2 3)] (list 9)))", "2");
}

#[test]
fn conj_vector_shared_element_still_readable() {
    // Read the shared inner list AFTER the conj — if it was double-freed, this
    // dereferences freed memory.
    assert_evals("(first (first (conj [(list 1 2 3)] (list 9))))", "1");
}

#[test]
fn conj_vector_at_scale() {
    // reduce + conj builds 100 vectors each sharing prior structure — shakes out
    // leaks/corruption that grow with allocation count.
    assert_evals(
        "(first (first (reduce (fn [acc x] (conj acc (list x x))) [] (range 100))))",
        "0",
    );
}

#[test]
fn assoc_map_shares_existing_value() {
    // :a's value list is shared between the source map and the assoc result.
    assert_evals("(first (get (assoc {:a (list 7 8)} :b 2) :a))", "7");
}

#[test]
fn merge_maps_shares_values() {
    assert_evals("(first (get (merge {:a (list 7 8)} {:b (list 3 4)}) :a))", "7");
}

#[test]
fn dissoc_map_shares_surviving_value() {
    assert_evals("(first (get (dissoc {:a (list 7 8) :b 2} :b) :a))", "7");
}

// An OWNED local used by an instruction and then returned: the refcount pass
// used to count only instruction uses, so `s`'s last instruction use got the
// Release and the function returned freed memory (garbage tag). The Return
// terminator is a use, after every instruction — the +1 transfers out.
#[test]
fn an_owned_local_used_then_returned_is_not_released_early() {
    assert_evals(r#"(let [s (str "a" "b")] (str s "!") s)"#, "ab");
    assert_evals(r#"(do (def f (fn [n] (let [s (str "a" n)] (str s "!") s))) (f 1))"#, "a1");
}
