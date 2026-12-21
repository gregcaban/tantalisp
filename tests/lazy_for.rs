//! Lazy sequences, phase V5 (`lazy-seqs.md` §12 "`for`" and "Realization
//! control", gate 13): `for` expands to the functions it describes, so it is
//! a list over lists and lazy when its first collection is lazy or an inner
//! one is; `doseq` gets the same binding grammar and compiles to nested
//! reductions; `run!` is one reduction.
//!
//! Tests named `guard_…` pass on the tree as it is and must keep passing.
//! Every other test fails until V5 lands. Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_for

mod common;
use common::lazy::*;

// ---------------------------------------------------------------------------
// for
// ---------------------------------------------------------------------------

#[test]
fn v5_for_with_one_binding_is_a_map() {
    prints(
        "(println (for [x (list 1 2 3)] (* x x)))
         (println (for [x [1 2 3]] [x]))
         (println (for [x (list)] x))
         (println (for [x (range 3)] (for [y (range x)] y)))
         (println (take 3 (for [x (range)] (* 2 x))))
         (println (list? (for [x (list 1 2)] x)))
         (println (list? (for [x (range 2)] x)))
         (println (count (for [x (range 7)] x)))
         (println (into [] (for [e {:a 1}] (nth e 1))))",
        &["(1 4 9)", "([1] [2] [3])", "()", "(() (0) (0 1))", "(0 2 4)", "true", "false", "7", "[1]"],
    );
}

#[test]
fn v5_for_when_let_while() {
    prints(
        "(println (for [x (range 6) :when (even? x)] x))
         (println (for [x (range 4) :let [y (* x 10)]] (+ x y)))
         (println (for [x (range) :while (< x 3)] x))
         (println (for [x (range 10) :while (< x 5) :when (odd? x)] x))
         (println (for [x (range 10) :let [a (* x x) b (+ a 1)] :when (even? b)] b))
         (println (for [x (range 6) :when (even? x) :when (> x 0)] x))
         (println (for [x (range 6) :when (> x 9)] x))
         (println (for [x (list 5 1 7) :while (> x 3)] x))",
        &["(0 2 4)", "(0 11 22 33)", "(0 1 2)", "(1 3)", "(2 10 26 50 82)", "(2 4)", "()", "(5)"],
    );
}

#[test]
fn v5_gate_13_the_proposals_own_example() {
    // §12. Infinite source; :when, :let and :while together; and it ENDS,
    // because :while stops the binding it follows.
    prints(
        "(println (for [x (range) :when (odd? x) :let [y (* x x)] :while (< y 100)] y))",
        &["(1 9 25 49 81)"],
    );
}

#[test]
fn v5_for_with_several_bindings_nests_rightmost_fastest() {
    prints(
        "(println (for [x [1 2] y [:a :b]] [x y]))
         (println (for [x (range 4) y (range x)] [x y]))
         (println (for [x [1 2] y [10 20] z [100]] (+ x y z)))
         (println (for [x [1 2] y (list)] x))
         (println (for [x (list) y [1 2]] x))
         (println (count (for [x (range 3) y (range 3)] 1)))
         (println (for [x [1 2] :let [k (* 10 x)] y [1 2]] (+ k y)))
         (println (count (for [x (range 5) :when (even? x) y (range x)] [x y])))
         (println (for [x [1 2 3] y [1 2 3] :while (< y x)] [x y]))
         (println (for [x [1 2 3] y [1 2 3] :when (< y x)] [x y]))
         (println (for [x [1 2 3] :while (< x 3) y [1 2]] [x y]))",
        &[
            "([1 :a] [1 :b] [2 :a] [2 :b])",
            "([1 0] [2 0] [2 1] [3 0] [3 1] [3 2])",
            "(111 121 112 122)",
            "()",
            "()",
            "9",
            "(11 12 21 22)",
            "6",
            "([2 1] [3 1] [3 2])",
            "([2 1] [3 1] [3 2])",
            "([1 1] [1 2] [2 1] [2 2])",
        ],
    );
}

#[test]
fn v5_for_is_lazy_when_its_first_collection_or_an_inner_one_is() {
    // §12: "It is lazy when its first collection is lazy, and when an inner
    // one is … (take 3 (for [x [1 2] y (range)] (list x y))) answers."
    prints(
        "(println (take 3 (for [x [1 2] y (range)] [x y])))
         (println (take 3 (for [x (range) :when (odd? x)] (* x x))))
         (println (take 4 (for [x (range) y (range x)] [x y])))
         (println (take 3 (for [x (range) y (range) :while (< y 2)] [x y])))
         (println (first (for [x (range) :when (> x 2) y (range)] [x y])))
         (println (first (for [x (range) :when (> x 1000000)] x)))",
        &["([1 0] [1 1] [1 2])", "(1 9 25)", "([1 0] [2 0] [2 1] [3 0])", "([0 0] [0 1] [1 0])", "[3 0]", "1000001"],
    );
}

#[test]
fn v5_for_runs_its_body_when_consumed_and_again_when_consumed_again() {
    // "A lazy `for` traversed twice computes twice, like any view."
    prints(
        &format!(
            "{COUNTERS}
             (def fr (for [x (lazy (list 1 2 3)) :when (ceven? x)] (cinc x)))
             (println (+ @calls @pcalls))
             (println (first fr))
             (println (str @calls \" \" @pcalls))
             (println (into [] fr))
             (println (into [] fr))
             (println (str @calls \" \" @pcalls))
             (def two (for [x (lazy (list 1 2)) y (lazy (list 1 2))] (cinc (+ x y))))
             (reset! calls 0)
             (println (first two))
             (println @calls)"
        ),
        &["0", "3", "1 2", "[3]", "[3]", "3 8", "3", "1"],
    );
}

#[test]
fn v5_for_is_the_functions_it_describes() {
    // "(for [x xs] (f x)) IS (map (fn [x] (f x)) xs), with the same arm, the
    // same cost and the same fusion": a list over a list, the same record
    // over a lazy seq, and a reduce over that runs the source's loop.
    prints(
        &format!(
            "{LAZY_PROBE}
             (println (type (for [x (list 1 2)] (inc x))))
             (println (type (for [x (range 2)] (inc x))))
             (println (= (for [x (range 5) :when (odd? x)] (* x x)) (map (fn [x] (* x x)) (filter odd? (range 5)))))
             (probe-reset)
             (println (reduce + 0 (for [x (Src. 0 10) :when (even? x)] (* x x))))
             (println (probe))
             (probe-reset)
             (println (reduce + 0 (for [x (Src. 0 3) y (list 10 20)] (+ x y))))
             (println (probe))
             (probe-reset)
             (println (into [] (for [x (Src. 0 4) :let [y (* 2 x)] :when (> y 2)] y)))
             (println (probe))"
        ),
        &[
            ":List", ":Mapped", "true", "120", "steps=0 reductions=1", "96", "steps=0 reductions=1", "[4 6]",
            "steps=0 reductions=1",
        ],
    );
}

// ---------------------------------------------------------------------------
// doseq
// ---------------------------------------------------------------------------

#[test]
fn guard_v5_doseq_with_one_binding() {
    prints(
        "(doseq [x (list 1 2)] (println x))
         (println (nil? (doseq [x [1]] x)))",
        &["1", "2", "true"],
    );
}

#[test]
fn v5_doseq_has_the_full_binding_grammar() {
    // Gate 13: "doseq over the same grammar".
    prints(
        "(doseq [x [1 2] y [:a :b]] (println (str x y)))
         (doseq [x (range 6) :when (even? x)] (println x))
         (doseq [x (range 3) :let [y (* x 10)]] (println (+ x y)))
         (doseq [x (range) :while (< x 2)] (println (str \"w\" x)))
         (doseq [x [1 2] y (range) :while (< y 2)] (println (str x \"-\" y)))
         (doseq [x (range 4) y (range x) :when (odd? (+ x y))] (println (str x \"+\" y)))
         (doseq [x [7 8]] (println x) (println (* 10 x)))
         (println (nil? (doseq [x [1 2] y [1 2]] x)))",
        &[
            "1:a", "1:b", "2:a", "2:b", "0", "2", "4", "0", "11", "22", "w0", "w1", "1-0", "1-1", "2-0", "2-1",
            "1+0", "2+1", "3+0", "3+2", "7", "70", "8", "80", "true",
        ],
    );
}

#[test]
fn v5_doseq_consumes_a_view_once_in_order() {
    prints(
        &format!(
            "{COUNTERS}
             (doseq [x (map cinc (list 1 2 3))] (println x))
             (println @calls)
             (doseq [x (take 2 (filter ceven? (range)))] (println x))
             (doseq [x (for [a (range 2) b (range 2)] [a b])] (println x))"
        ),
        &["2", "3", "4", "3", "0", "2", "[0 0]", "[0 1]", "[1 0]", "[1 1]"],
    );
}

#[test]
fn v5_doseq_compiles_to_nested_reductions() {
    // "no result sequence, and no cursor": the source's loop runs and its
    // cursor is never stepped, for one binding and for the outer of two.
    prints(
        &format!(
            "{LAZY_PROBE}
             (def acc (atom 0))
             (doseq [x (map inc (Src. 0 4))] (swap! acc + x))
             (println @acc)
             (println (probe))
             (probe-reset) (reset! acc 0)
             (doseq [x (Src. 0 3) y (list 10 20)] (swap! acc + (+ x y)))
             (println @acc)
             (println (probe))
             (probe-reset) (reset! acc 0)
             (doseq [x (Src. 0 6) :when (even? x) :let [y (* x x)]] (swap! acc + y))
             (println @acc)
             (println (probe))
             (probe-reset) (reset! acc 0)
             (doseq [x (list 1 2) y (Src. 0 3)] (swap! acc + y))
             (println @acc)
             (println (probe))"
        ),
        &[
            "10", "steps=0 reductions=1", "96", "steps=0 reductions=1", "20", "steps=0 reductions=1", "6",
            "steps=0 reductions=2",
        ],
    );
}

#[test]
fn v5_doseq_allocates_no_sequence() {
    // Gate 13. Max RSS flat between 1M and 5M iterations.
    let prog = |n: u64| format!("(def acc (atom 0)) (doseq [x (range {n}) :when (even? x)] (reset! acc x)) (println @acc)");
    let small = max_rss_bytes(&prog(1_000_000), LONG_TIMEOUT);
    let large = max_rss_bytes(&prog(5_000_000), LONG_TIMEOUT);
    assert!(
        (large as f64) < (small as f64) * 1.25,
        "doseq builds something that grows: {small} bytes at 1M, {large} at 5M"
    );
}

// ---------------------------------------------------------------------------
// run!
// ---------------------------------------------------------------------------

#[test]
fn v5_run_is_one_reduction_for_effect() {
    // "(run! f coll) is (dorun (map f coll)) as one reduction."
    prints(
        &format!(
            "{LAZY_PROBE}
             (run! println (map inc [1 2]))
             (println (nil? (run! identity (range 3))))
             (def acc (atom 0))
             (run! (fn [x] (swap! acc + x)) (filter even? (Src. 0 10)))
             (println @acc)
             (println (probe))"
        ),
        &["2", "3", "true", "20", "steps=0 reductions=1"],
    );
}
