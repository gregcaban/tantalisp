//! Lazy sequences, prerequisites P1, P2, P3 and P5 (`lazy-seqs.md` §14):
//! fixes to the existing tree that the proposal found and depends on.
//!
//! - P1: `free_lisp_val` releases iteratively (§3.5(b), §11).
//! - P2: `cons` onto a non-list seq builds a `Cons` record (§3.5(a), §8).
//! - P3: sequential `=` across lists, vectors and seq records (§3.5(d), §12).
//! - P5: stacked view layers trap instead of aborting the process (§11).
//!
//! P4 is "atoms merged" and has no test of its own.
//!
//! Tests named `guard_…` pass on the tree as it is and must keep passing.
//! Every other test fails until its phase lands. Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_prereqs

mod common;
use common::lazy::*;

// ============================================================================
// P1: iterative free
// ============================================================================

/// Builders that loop, so that building is never what overflows.
const BUILDERS: &str = "
(defn build [n@Int acc] (if (> n 0) (recur (- n 1) (cons n acc)) acc))
(deftype Node [v next])
(defn chain [n@Int acc] (if (> n 0) (recur (- n 1) (Node. n acc)) acc))
(defn atoms [n@Int acc] (if (> n 0) (recur (- n 1) (atom acc)) acc))
(defn thunks [n@Int acc] (if (> n 0) (recur (- n 1) (fn [] acc)) acc))
(defn nest [n@Int acc] (if (> n 0) (recur (- n 1) [acc]) acc))
";

#[test]
fn p1_a_two_million_element_list_is_dropped_without_overflow() {
    // Gate 18, list half. Dropped twice: as a temporary and as a redefined global.
    prints_within(
        &format!(
            "{BUILDERS}
             (println (first (build 2000000 '())))
             (def big (build 2000000 '()))
             (println (first big))
             (def big nil)
             (println :freed)"
        ),
        &["1", "1", ":freed"],
        LONG_TIMEOUT,
    );
}

#[test]
fn p1_a_long_chain_of_records_is_dropped_without_overflow() {
    // "every type whose payload can lead back to the same type": record fields.
    prints_within(
        &format!("{BUILDERS} (println (.v (chain 1000000 nil))) (println :freed)"),
        &["1", ":freed"],
        LONG_TIMEOUT,
    );
}

#[test]
fn p1_a_long_chain_of_atoms_is_dropped_without_overflow() {
    // Atom contents: the LazySeq cell is an atom, so this is half of every lazy chain.
    prints_within(
        &format!("{BUILDERS} (println (type (atoms 1000000 nil))) (println :freed)"),
        &[":Atom", ":freed"],
        LONG_TIMEOUT,
    );
}

#[test]
fn p1_a_long_chain_of_closures_is_dropped_without_overflow() {
    // Closure captures: a pending cell holds its thunk, the thunk its captures.
    prints_within(
        &format!("{BUILDERS} (println (fn? (thunks 1000000 nil))) (println :freed)"),
        &["true", ":freed"],
        LONG_TIMEOUT,
    );
}

#[test]
fn p1_deeply_nested_vectors_are_dropped_without_overflow() {
    prints_within(
        &format!("{BUILDERS} (println (count (nest 1000000 []))) (println :freed)"),
        &["1", ":freed"],
        LONG_TIMEOUT,
    );
}

#[test]
fn p1_a_shared_tail_survives_the_release_of_one_owner() {
    // A worklist free must stop at a cell someone else still holds: `b` shares
    // all of `a`. Dropping `a` frees nothing; dropping `b` frees the lot.
    prints_within(
        &format!(
            "{BUILDERS}
             (def a (build 500000 '()))
             (def b (cons 0 a))
             (def c (cons -1 a))
             (def a nil)
             (println (reduce + 0 b))
             (def b nil)
             (println (reduce + 0 c))
             (def c nil)
             (println :freed)"
        ),
        &["125000250000", "125000249999", ":freed"],
        LONG_TIMEOUT,
    );
}

// ============================================================================
// P2: `cons` and the `Cons` record
// ============================================================================

#[test]
fn p2_cons_onto_a_vector_seq_is_a_proper_sequence() {
    // §3.5(a): today this prints (1 . (2 3)), counts 1, and walking it segfaults.
    prints(
        "(def c (cons 1 (seq [2 3])))
         (println c)
         (println (count c))
         (println (first c))
         (println (rest c))
         (println (empty? c))
         (println (reduce + 0 c))
         (println (into [] c))
         (println (nth c 2))
         (println (last c))",
        &["(1 2 3)", "3", "1", "(2 3)", "false", "6", "[1 2 3]", "3", "3"],
    );
}

#[test]
fn p2_cons_onto_a_non_list_seq_is_a_cons_record() {
    prints(
        "(println (type (cons 1 (seq [2 3]))))
         (println (list? (cons 1 (seq [2 3]))))
         (println (get (inferred-type (cons 1 (seq [2 3]))) :type))",
        &[":Cons", "false", "Cons"],
    );
}

#[test]
fn p2_cons_onto_a_collection_conses_onto_its_seq() {
    // §8 table, row 3: a Vector, String, Map or Set tail is seq'd.
    prints(
        "(println (cons 0 [1 2]))
         (println (type (cons 0 [1 2])))
         (println (count (cons 0 [])))
         (println (cons 0 []))
         (println (count (cons \\a \"bc\")))
         (println (count (cons [:z 0] {:a 1 :b 2})))
         (println (count (cons 0 #{1 2})))
         (println (reduce + 0 (cons 10 #{1 2})))",
        &["(0 1 2)", ":Cons", "1", "(0)", "3", "3", "3", "13"],
    );
}

#[test]
fn guard_p2_cons_onto_a_list_is_still_a_list() {
    // §8 table, row 1: today's ListCons, unchanged, typed List<T>.
    prints(
        "(println (type (cons 1 (list 2 3))))
         (println (type (cons 1 '())))
         (println (list? (cons 1 (list 2 3))))
         (println (get (inferred-type (cons 1 (list 2 3))) :type))
         (println (cons 1 (list 2 3)))
         (println (cons 1 nil))",
        &[":List", ":List", "true", "List<Int>", "(1 2 3)", "(1)"],
    );
}

#[test]
fn guard_p2_cons_onto_a_scalar_is_still_an_improper_cell() {
    // §8 table, last row.
    prints(
        "(println (cons 1 2))
         (println (cons 1 :k))
         (println (cons 1 2.5))
         (println (cons 1 true))",
        &["(1 . 2)", "(1 . :k)", "(1 . 2.5)", "(1 . true)"],
    );
}

#[test]
fn p2_cons_with_an_untyped_tail_chooses_at_runtime() {
    // §8 table, row 4: a tail typed Any. `tails` is heterogeneous, so each
    // element comes out as Any and one compiled `kons` serves all three.
    prints(
        "(def tails [(list 2 3) (seq [2 3]) 5 [2 3]])
         (defn kons [x t] (cons x t))
         (println (type (kons 1 (nth tails 0))))
         (println (kons 1 (nth tails 0)))
         (println (type (kons 1 (nth tails 1))))
         (println (kons 1 (nth tails 1)))
         (println (reduce + 0 (kons 1 (nth tails 1))))
         (println (kons 1 (nth tails 2)))
         (println (type (kons 1 (nth tails 3))))
         (println (count (kons 1 (nth tails 3))))",
        &[":List", "(1 2 3)", ":Cons", "(1 2 3)", "6", "(1 . 5)", ":Cons", "3"],
    );
}

#[test]
fn p2_a_cons_is_a_seq_like_any_other() {
    // Cons onto Cons, onto a user Seq type, and as the source of a pipeline.
    prints(
        &format!(
            "{PROBE}
             (def c (cons 0 (cons 1 (seq [2 3]))))
             (println c)
             (println (count c))
             (println (seq c))
             (println (rest (rest c)))
             (println (empty? (rest (cons 1 (seq [])))))
             (def u (cons 9 (Src. 0 3)))
             (println (type u))
             (println (reduce + 0 u))
             (println (into [] u))
             (println (reduce + 0 (map inc (cons 1 (seq [2 3])))))
             (println (into [] (filter even? (cons 1 (seq [2 3 4])))))"
        ),
        &["(0 1 2 3)", "4", "(0 1 2 3)", "(2 3)", "true", ":Cons", "12", "[9 0 1 2]", "9", "[2 4]"],
    );
}

#[test]
fn p2_a_value_typed_list_is_never_a_record() {
    // The invariant §8 buys. A function annotated to take a List walks with
    // the list intrinsics; handing it a cons-onto-a-seq must be a type error
    // or a clean trap, never a walk over a record's bytes.
    let out = run(
        "(defn sum-list [xs@'(Int) acc@Int] (if (empty? xs) acc (recur (rest xs) (+ acc (first xs)))))
         (println (sum-list (cons 1 (list 2 3)) 0))
         (println (sum-list (cons 1 (seq [2 3])) 0))",
    );
    assert!(
        !out.timed_out && out.code.is_some(),
        "a Cons reached code specialized for List<Int>: {}",
        out.describe()
    );
    assert!(out.stdout.contains("6"), "the list case must still work: {}", out.describe());
    // Either answer is sound: it is rejected, or it is accepted and walks correctly.
    let lines = out.lines();
    assert!(
        out.code == Some(1) || lines.as_deref() == Some(&["6".to_string(), "6".to_string()][..]),
        "neither a clean error nor the right answer: {}",
        out.describe()
    );
}

#[test]
fn guard_p2_macro_expansion_still_splices_real_lists() {
    // §12: `concat` stays a primop because macro expansion needs real lists.
    // Splicing a vector, a list and a nested expansion still works.
    prints(
        "(defmacro sum-all [v] `(+ ~@v))
         (println (sum-all [1 2 3]))
         (defmacro my-list [& xs] `(list ~@xs ~@xs))
         (println (my-list 1 2))
         (defmacro unless2 [c & body] `(if ~c nil (do ~@body)))
         (println (unless2 false 1 2 3))",
        &["6", "(1 2 1 2)", "3"],
    );
}

// ============================================================================
// P3: sequential equality
// ============================================================================

#[test]
fn p3_sequential_values_are_equal_when_their_elements_are() {
    // §3.5(d): today a list, a vector and a vector's seq are never `=` to each other.
    prints(
        "(println (= (seq [1 2]) (list 1 2)))
         (println (= (list 1 2) (seq [1 2])))
         (println (= (list 1 2) [1 2]))
         (println (= [1 2] (list 1 2)))
         (println (= (seq [1 2]) [1 2]))
         (println (= (list) []))
         (println (= [] (list)))
         (println (= (rest (list 1)) (rest [1])))
         (println (= (rest \"xab\") (list \\a \\b)))
         (println (= (list [1 2] (list 3)) [(list 1 2) [3]]))",
        &["true", "true", "true", "true", "true", "true", "true", "true", "true", "true"],
    );
}

#[test]
fn guard_p3_sequential_values_differ_by_length_or_element() {
    prints(
        "(println (= (list 1 2) [1 2 3]))
         (println (= (list 1 2 3) [1 2]))
         (println (= (list 1 2) [1 3]))
         (println (= (list) [nil]))
         (println (= (seq [1 2]) (list 2 1)))
         (println (= (list [1 2]) [(list 1 3)]))",
        &["false", "false", "false", "false", "false", "false"],
    );
}

#[test]
fn p3_not_equal_is_the_negation_of_equal() {
    // core.tlsp: "implementing `=` does not give you `!=`". Both must move.
    prints(
        "(println (!= (list 1 2) [1 2]))
         (println (!= (seq [1 2]) (list 1 2)))
         (println (!= (list 1 2) [1 3]))
         (println (not= (list 1 2) [1 2]))",
        &["false", "false", "true", "false"],
    );
}

#[test]
fn guard_p3_a_sequence_is_not_equal_to_a_non_sequential_value() {
    // "two values are equal when BOTH are sequential": a string, a map, a set,
    // a scalar and nil are not, whatever their elements are.
    prints(
        "(println (= (list \\a \\b) \"ab\"))
         (println (= \"ab\" (list \\a \\b)))
         (println (= (list [:a 1]) {:a 1}))
         (println (= [1 2] #{1 2}))
         (println (= [1] 1))
         (println (= (list) nil))
         (println (= [] nil))",
        &["false", "false", "false", "false", "false", "false", "false"],
    );
}

#[test]
fn p3_a_cons_is_equal_to_the_list_with_its_elements() {
    prints(
        "(println (= (cons 1 (seq [2 3])) (list 1 2 3)))
         (println (= [1 2 3] (cons 1 (seq [2 3]))))
         (println (= (cons 1 (seq [2 3])) (cons 1 [2 3])))
         (println (= (cons 1 (seq [2 3])) (list 1 2)))
         (println (= (cons 1 [2]) (cons 1 2)))",
        &["true", "true", "true", "false", "false"],
    );
}

// ============================================================================
// P5: stacked layers trap instead of aborting
// ============================================================================

#[test]
fn p5_twenty_thousand_stacked_views_are_a_trap_that_names_doall() {
    // §11 "Stacked layers": measured today with nested lazy records, 20 000
    // layers abort the process. The gate is the behaviour: a clean error, with
    // a message that names the cause and `doall`. The accumulator starts lazy,
    // so every `concat` wraps one more view; from `(list)` it would be a list
    // rebuilt each time and nothing would stack.
    traps_within(
        "(def stacked (reduce (fn [acc x] (concat acc (list x))) (lazy (list)) (range 20000)))
         (println (first stacked))",
        &["doall"],
        LONG_TIMEOUT,
    );
}

#[test]
fn p5_the_filter_on_filter_sieve_is_a_trap_not_a_crash() {
    // §4.1's classic: each prime wraps the candidates in one more filter.
    traps_within(
        "(defn strike [s p] (filter (fn [x] (not= 0 (rem x p))) s))
         (defn nth-prime [s n@Int] (if (= n 0) (first s) (recur (strike (rest s) (first s)) (- n 1))))
         (println (nth-prime (range 2 100000000) 20000))",
        &["doall"],
        LONG_TIMEOUT,
    );
}

#[test]
fn p5_a_few_hundred_stacked_views_just_work() {
    // The control: the check must not fire on ordinary nesting.
    prints(
        "(def stacked (reduce (fn [acc x] (concat acc (list x))) (lazy (list)) (range 300)))
         (println (first stacked))
         (println (count stacked))
         (println (last stacked))
         (defn strike [s p] (filter (fn [x] (not= 0 (rem x p))) s))
         (defn nth-prime [s n@Int] (if (= n 0) (first s) (recur (strike (rest s) (first s)) (- n 1))))
         (println (nth-prime (range 2 100000000) 100))",
        &["0", "300", "299", "547"],
    );
}
