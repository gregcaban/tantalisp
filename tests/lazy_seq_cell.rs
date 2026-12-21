//! Lazy sequences, phase V6 (`lazy-seqs.md` §7, §9, §11, §12; gates 14–20):
//! `lazy-seq`, the memoized cell, `lazy-cat`, `repeatedly`, `realized?`.
//!
//! What the cell promises, and each has tests below:
//!   1. the body runs at most once, when first asked (gate 14);
//!   2. everything behind a cell is remembered, element by element (gate 15);
//!   3. whatever the body answers becomes a seq, or a named error (gate 20);
//!   4. self-referential definitions are linear (gate 16);
//!   5. forcing is iterative, so no chain of cells grows the stack;
//!   6. a cell that forces itself is a clean error (gate 19);
//!   7. a realized chain of any length can be dropped (gate 18).
//!
//! Poisoning across top-level forms (gate 19) needs a session that survives a
//! trap and is in `lazy_session.rs`. The thunk-release refcount (gate 17) needs
//! `Tantalisp::global_refcount`, which is crate-private, and is in
//! `src/codegen/codegen/codegen_test.rs`.
//!
//! Every test here fails until V6 lands. Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_seq_cell

mod common;
use common::lazy::*;

/// The hand-written lazy functions of §2 and §3.1, ported with the one edit
/// the proposal names: `(if (empty? s) nil …)` in place of `when-let`.
const LAZY_FNS: &str = "
(defn lrange [i n] (lazy-seq (if (>= i n) nil (cons i (lrange (+ i 1) n)))))
(defn lfrom [i] (lazy-seq (cons i (lfrom (+ i 1)))))
(defn lmap [f s] (lazy-seq (if (empty? s) nil (cons (f (first s)) (lmap f (rest s))))))
(defn lfilter [p s]
  (lazy-seq
    (if (empty? s)
      nil
      (if (p (first s))
        (cons (first s) (lfilter p (rest s)))
        (lfilter p (rest s))))))
";

// ============================================================================
// 1. Once, and only when asked (gate 14)
// ============================================================================

#[test]
fn v6_gate_14_the_body_runs_once_across_first_rest_and_empty() {
    prints(
        "(println (let [n (atom 0) s (lazy-seq (swap! n inc) (list 1 2))] (first s) (rest s) (empty? s) @n))",
        &["1"],
    );
}

#[test]
fn v6_the_body_does_not_run_until_the_seq_is_asked() {
    prints(
        "(def n (atom 0))
         (def s (lazy-seq (swap! n inc) (println :running) (list 1 2 3)))
         (println @n)
         (println (realized? s))
         (println (type s))
         (def t (map inc s))
         (def u (cons 0 s))
         (println @n)
         (println (first s))
         (println @n)
         (println (realized? s))
         (println (into [] s))
         (println (count s))
         (println s)
         (println @n)",
        &["0", "false", ":LazySeq", "0", ":running", "1", "1", "true", "[1 2 3]", "3", "(1 2 3)", "1"],
    );
}

#[test]
fn v6_a_lazy_seq_is_a_seq_like_any_other() {
    prints(
        "(def s (lazy-seq (list 1 2 3)))
         (println (list? s))
         (println (empty? s))
         (println (first s))
         (println (rest s))
         (println (second s))
         (println (nth s 2))
         (println (last s))
         (println (count s))
         (println (reduce + 0 s))
         (println (into [] (map inc s)))
         (println (type (map inc s)))
         (println (into [] (filter odd? s)))
         (println (str s))
         (println [s])
         (println (= s (list 1 2 3)))
         (println (= [1 2 3] s))
         (println (= s (lazy-seq [1 2 3])))
         (println (= s (list 1 2)))
         (println (reverse s))
         (println (type (cons 0 s)))
         (println (cons 0 s))",
        &[
            "false", "false", "1", "(2 3)", "2", "3", "3", "3", "6", "[2 3 4]", ":Mapped", "[1 3]",
            "(1 2 3)", "[(1 2 3)]", "true", "true", "true", "false", "(3 2 1)", ":Cons", "(0 1 2 3)",
        ],
    );
}

#[test]
fn v6_realized_is_false_for_a_view_and_tracks_each_cell() {
    // §7: `Pending`, implemented by LazySeq; "each view record gets a row
    // answering false: a view is never realized".
    prints(
        "(println (realized? (map inc (lazy [1]))))
         (println (realized? (filter even? (lazy [1]))))
         (println (realized? (range 3)))
         (println (realized? (take 1 (range))))
         (def s (lazy-seq (cons 1 (lazy-seq (list 2)))))
         (println (realized? s))
         (first s)
         (println (realized? s))
         (println (realized? (rest s)))
         (first (rest s))
         (println (realized? (rest s)))",
        &["false", "false", "false", "false", "false", "true", "false", "true"],
    );
}

// ============================================================================
// 2. Everything behind a cell is remembered (gate 15, §7 "The cached form")
// ============================================================================

#[test]
fn v6_gate_15_lazy_seq_caches_a_view() {
    prints(
        &format!(
            "{COUNTERS}
             (def s (lazy-seq (map cinc (lazy [1 2 3]))))
             (println @calls)
             (println (first s))
             (println @calls)
             (println (first s))
             (println @calls)
             (println (into [] s))
             (println (into [] s))
             (println (reduce + 0 s))
             (println @calls)"
        ),
        &["0", "2", "1", "2", "1", "[2 3 4]", "[2 3 4]", "9", "3"],
    );
}

#[test]
fn v6_a_cached_view_is_realized_one_element_at_a_time() {
    // "runs body once and caches the result, element by element" (§1), and no
    // chunking (§13): the second element is not computed until it is asked.
    prints(
        &format!(
            "{COUNTERS}
             (def s (lazy-seq (map cinc (range))))
             (println (first s))
             (println @calls)
             (println (first (rest s)))
             (println @calls)
             (println (nth s 5))
             (println @calls)
             (println (into [] (take 3 s)))
             (println @calls)
             (println (into [] (take 8 s)))
             (println @calls)"
        ),
        &["1", "1", "2", "2", "6", "6", "[1 2 3]", "6", "[1 2 3 4 5 6 7 8]", "8"],
    );
}

#[test]
fn v6_caching_reaches_through_every_kind_of_view() {
    // The invariant: "Stepping through a lazy-seq never reaches an uncached view."
    prints(
        &format!(
            "{COUNTERS}
             (def a (lazy-seq (filter ceven? (map cinc (lazy (list 1 2 3 4))))))
             (println (into [] a)) (println (into [] a))
             (println (str @calls \" \" @pcalls))
             (reset! calls 0)
             (def b (lazy-seq (concat (map cinc (lazy [1 2])) (map cinc (lazy (list 3))))))
             (println (into [] b)) (println (into [] b))
             (println @calls)
             (reset! calls 0)
             (def c (lazy-seq (cons 0 (map cinc (lazy [1 2])))))
             (println (into [] c)) (println (into [] c))
             (println @calls)
             (reset! calls 0)
             (def d (lazy-seq (for [x (lazy [1 2]) y [10 20]] (cinc (+ x y)))))
             (println (into [] d)) (println (into [] d))
             (println @calls)
             (reset! calls 0)
             (def e (lazy-seq (take 2 (map cinc (range)))))
             (println (into [] e)) (println (into [] e))
             (println @calls)"
        ),
        &[
            "[2 4]", "[2 4]", "4 4", "[2 3 4]", "[2 3 4]", "3", "[0 2 3]", "[0 2 3]", "2", "[12 22 13 23]",
            "[12 22 13 23]", "4", "[1 2]", "[1 2]", "2",
        ],
    );
}

#[test]
fn v6_rest_of_a_lazy_seq_is_a_lazy_seq_or_a_list() {
    // §7: "(rest s) on a LazySeq is a LazySeq or a List, never an arbitrary seq."
    prints(
        "(println (type (rest (lazy-seq (list 1 2)))))
         (println (type (rest (lazy-seq (cons 1 (list 2))))))
         (println (type (rest (lazy-seq (map inc (lazy [1 2 3]))))))
         (println (type (rest (lazy-seq [1 2 3]))))
         (println (type (rest (lazy-seq (range)))))
         (println (type (rest (lazy-seq (cons 1 (map inc (lazy [1 2])))))))
         (println (type (rest (lazy-seq (map inc [1 2 3])))))
         (println (type (rest (lazy-seq (cons 1 (lazy-seq (list 2)))))))
         (println (type (rest (lazy-seq (cons 1 [2 3])))))
         (println (type (rest (rest (lazy-seq (filter even? (range)))))))
         (println (type (rest (lazy-seq (seq [1 2])))))",
        &[
            ":List", ":List", ":LazySeq", ":LazySeq", ":LazySeq", ":LazySeq", ":List", ":LazySeq", ":LazySeq",
            ":LazySeq", ":LazySeq",
        ],
    );
}

#[test]
fn v6_doall_forces_a_lazy_seq_to_its_end_and_answers_it() {
    // §12: "a LazySeq is forced to its end and answers itself."
    prints(
        &format!(
            "{COUNTERS}
             (def s (lazy-seq (map cinc (lazy [1 2 3]))))
             (def d (doall s))
             (println @calls)
             (println (type d))
             (println (realized? s))
             (println (into [] s))
             (println (into [] d))
             (println @calls)
             (def t (lazy-seq (map cinc (lazy [1 2 3]))))
             (println (nil? (dorun t)))
             (println @calls)
             (println (into [] t))
             (println @calls)"
        ),
        &["3", ":LazySeq", "true", "[2 3 4]", "[2 3 4]", "3", "true", "6", "[2 3 4]", "6"],
    );
}

// ============================================================================
// 3. Body normalization (gate 20, §7 `lazy-value`)
// ============================================================================

#[test]
fn v6_gate_20_a_body_may_answer_any_seqable_or_nil() {
    prints(
        "(println (lazy-seq nil))
         (println (empty? (lazy-seq nil)))
         (println (count (lazy-seq nil)))
         (println (lazy-seq (list)))
         (println (empty? (lazy-seq (list))))
         (println (lazy-seq [1 2]))
         (println (first (lazy-seq [1 2])))
         (println (rest (lazy-seq [1 2])))
         (println (count (lazy-seq \"ab\")))
         (println (= (first (lazy-seq \"ab\")) \\a))
         (println (lazy-seq (list 1)))
         (println (lazy-seq (map inc [1 2])))
         (println (lazy-seq (lazy-seq (list 7 8))))
         (println (count (lazy-seq {:a 1 :b 2})))
         (println (reduce + 0 (lazy-seq #{1 2 3})))
         (println (lazy-seq (range 3)))
         (println (lazy-seq (cons 1 (map inc [1 2]))))
         (println (lazy-seq (cons 1 nil)))
         (println (lazy-seq (seq [])))
         (println (empty? (lazy-seq (filter even? (list 1 3)))))
         (println (lazy-seq))
         (println (lazy-seq 1 2 (list 3)))",
        &[
            "()", "true", "0", "()", "true", "(1 2)", "1", "(2)", "2", "true", "(1)", "(2 3)", "(7 8)", "2", "6",
            "(0 1 2)", "(1 2 3)", "(1)", "()", "true", "()", "(3)",
        ],
    );
}

#[test]
fn v6_gate_20_a_body_that_is_not_seqable_is_an_error_naming_its_type() {
    traps("(println (first (lazy-seq 5)))", &["Int"]);
    traps("(println (empty? (lazy-seq 5)))", &["Int"]);
    traps("(println (rest (lazy-seq (+ 2 3))))", &["Int"]);
}

#[test]
fn v6_first_of_an_empty_lazy_seq_traps() {
    traps("(println (first (lazy-seq nil)))", &["empty"]);
}

#[test]
fn v6_a_clojure_body_ported_without_the_empty_edit_traps_and_names_it() {
    // §2: "A body ported without that edit does not spin or go quietly wrong:
    // on the empty seq it reaches (first s), which traps and names the problem."
    let before = traps(
        "(defn my-map [f coll]
           (lazy-seq (when-let [s (seq coll)] (cons (f (first s)) (my-map f (rest s))))))
         (println (first (my-map inc (list 1 2))))
         (println (into [] (my-map inc (list 1 2))))",
        &["first", "empty"],
    );
    assert!(before.iter().any(|l| l == "2"), "the non-empty prefix must still work: {before:?}");
}

#[test]
fn v6_the_ported_lazy_functions_work() {
    prints(
        &format!(
            "{LAZY_FNS}
             (println (lrange 0 5))
             (println (lrange 3 3))
             (println (lmap inc (list 1 2 3)))
             (println (lmap inc (lrange 0 3)))
             (println (lfilter even? (lrange 0 7)))
             (println (into [] (take 3 (lfrom 10))))
             (println (into [] (take 3 (lmap (fn [x] (* x x)) (lfrom 1)))))
             (println (first (lfilter (fn [x] (> x 50)) (lfrom 0))))
             (println (reduce + 0 (lrange 0 101)))
             (println (count (lrange 0 1000)))"
        ),
        &["(0 1 2 3 4)", "()", "(2 3 4)", "(1 2 3)", "(0 2 4 6)", "[10 11 12]", "[1 4 9]", "51", "5050", "1000"],
    );
}

// ============================================================================
// 4. lazy-cat, repeatedly, and self-reference (gate 16)
// ============================================================================

#[test]
fn v6_lazy_cat_concatenates_without_evaluating_its_arguments() {
    // §12: Clojure's own definition, each collection wrapped in a lazy-seq.
    prints(
        "(def k (atom 0))
         (def lc (lazy-cat (do (swap! k inc) [1 2]) (do (swap! k inc) (list 3)) (do (swap! k inc) (range 4 6))))
         (println @k)
         (println (first lc))
         (println @k)
         (println (into [] lc))
         (println @k)
         (println (into [] lc))
         (println @k)
         (println (lazy-cat))
         (println (lazy-cat [1]))
         (println (into [] (take 3 (lazy-cat [1] (range)))))",
        &["0", "1", "1", "[1 2 3 4 5]", "3", "[1 2 3 4 5]", "3", "()", "(1)", "[1 0 1]"],
    );
}

#[test]
fn v6_repeatedly_is_memoized() {
    // §6: "Its function is side-effecting by purpose, so two traversals of an
    // uncached view would see different elements. It is … a memoized cell."
    prints(
        "(def k (atom 0))
         (def r (repeatedly-n 3 (fn [] (swap! k inc))))
         (println @k)
         (println (type r))
         (println (into [] r))
         (println (into [] r))
         (println @k)
         (println (count (repeatedly-n 0 (fn [] 1))))
         (def inf (repeatedly (fn [] (swap! k inc))))
         (println @k)
         (println (into [] (take 2 inf)))
         (println (into [] (take 3 inf)))
         (println @k)
         (println (type inf))",
        &["0", ":LazySeq", "[1 2 3]", "[1 2 3]", "3", "0", "3", "[4 5]", "[4 5 6]", "6", ":LazySeq"],
    );
}

#[test]
fn v6_gate_16_fibs_is_linear() {
    // §7's definition, with `map2` for the two-collection map (§12). Each
    // element is one addition over cells already filled. If the cell cached
    // only the view, element 60 would take 10^12 additions.
    prints(
        "(def adds (atom 0))
         (defn cplus [a b] (swap! adds inc) (+ a b))
         (def fibs (lazy-cat [0 1] (map2 cplus fibs (rest fibs))))
         (println (into [] (take 10 fibs)))
         (println (nth fibs 60))
         (println (<= @adds 120))
         (println (nth fibs 60))
         (println (nth fibs 90))
         (println (<= @adds 180))",
        &["[0 1 1 2 3 5 8 13 21 34]", "1548008755920", "true", "1548008755920", "2880067194370816120", "true"],
    );
}

#[test]
fn v6_gate_16_nats_is_linear() {
    prints(
        &format!(
            "{COUNTERS}
             (def nats (lazy-seq (cons 0 (map cinc nats))))
             (println (into [] (take 5 nats)))
             (println (nth nats 5000))
             (println (<= @calls 10000))
             (println (nth nats 5000))
             (println (<= @calls 10000))"
        ),
        &["[0 1 2 3 4]", "5000", "true", "5000", "true"],
    );
}

#[test]
fn v6_the_summary_examples_work() {
    // §1, verbatim but for `map2`.
    prints(
        "(defn fib-seq [a b] (lazy-seq (cons a (fib-seq b (+ a b)))))
         (println (into [] (take 10 (fib-seq 0 1))))
         (println (nth (fib-seq 0 1) 80))
         (def fibs (lazy-cat [0 1] (map2 + fibs (rest fibs))))
         (println (into [] (take 8 fibs)))
         (println (into [] (take 3 (for [x (range) :when (odd? x)] (* x x)))))
         (println (take 5 (map inc (range))))
         (println (into [] (map inc [1 2 3])))",
        &[
            "[0 1 1 2 3 5 8 13 21 34]", "23416728348467685", "[0 1 1 2 3 5 8 13]", "[1 9 25]", "(1 2 3 4 5)",
            "[2 3 4]",
        ],
    );
}

#[test]
fn v6_the_sieve_runs_on_views_inside_cells() {
    prints(
        "(defn sieve [s]
           (lazy-seq (cons (first s) (sieve (filter (fn [x] (not= 0 (rem x (first s)))) (rest s))))))
         (println (into [] (take 10 (sieve (iterate inc 2)))))",
        &["[2 3 5 7 11 13 17 19 23 29]"],
    );
}

// ============================================================================
// 5. Forcing is iterative (§7 `lazy-force`; §4.1, §4.2)
// ============================================================================

#[test]
fn v6_nested_lazy_seqs_forward_to_the_innermost_and_each_body_runs_once() {
    prints(
        "(def n (atom 0))
         (def inner (lazy-seq (swap! n inc) (list 1 2)))
         (def middle (lazy-seq (swap! n inc) inner))
         (def outer (lazy-seq (swap! n inc) middle))
         (println (first outer))
         (println @n)
         (println (realized? inner))
         (println (realized? middle))
         (println (into [] inner))
         (println (into [] middle))
         (println (into [] outer))
         (println @n)",
        &["1", "3", "true", "true", "[1 2]", "[1 2]", "[1 2]", "3"],
    );
}

#[test]
fn v6_a_million_forwarding_cells_use_constant_stack() {
    // SRFI 45's point: a body that answers another lazy seq is followed in a loop.
    prints_within(
        "(defn fwd [n] (lazy-seq (if (> n 0) (fwd (- n 1)) (list :done))))
         (println (first (fwd 1000000)))",
        &[":done"],
        LONG_TIMEOUT,
    );
}

#[test]
fn v6_a_lazy_filter_over_a_long_rejected_run_uses_constant_stack() {
    // Clojure's reason for the seq() loop: "what keeps filter from growing
    // the stack across a long run of rejected elements".
    prints_within(
        &format!("{LAZY_FNS} (println (first (lfilter (fn [x] (> x 1000000)) (range))))"),
        &["1000001"],
        LONG_TIMEOUT,
    );
}

#[test]
fn v6_walking_a_long_lazy_seq_uses_constant_stack() {
    prints_within(
        &format!(
            "{LAZY_FNS} {WALK}
             (println (walk-count (lrange 0 300000) 0))
             (println (nth (lfrom 0) 300000))
             (println (reduce + 0 (lrange 0 300000)))
             (println (count (lmap inc (lrange 0 300000))))
             (println (last (lazy-seq (map inc (range 300000)))))"
        ),
        &["300000", "300000", "44999850000", "300000", "300000"],
        LONG_TIMEOUT,
    );
}

// ============================================================================
// 6. Re-entrancy (gate 19, first half)
// ============================================================================

#[test]
fn v6_gate_19_a_lazy_seq_that_forces_itself_through_an_atom_is_an_error() {
    // GHC's <<loop>>, OCaml's Lazy.Undefined: an error naming it, not a crash.
    traps(
        "(def cell (atom nil))
         (reset! cell (lazy-seq (list (first @cell))))
         (println (first @cell))",
        &["lazy seq", "being realized"],
    );
}

#[test]
fn v6_a_lazy_seq_that_forces_itself_through_its_own_global_is_an_error() {
    traps("(def s (lazy-seq (cons (first s) nil))) (println (first s))", &["lazy seq", "being realized"]);
    traps("(def s (lazy-seq (if (empty? s) nil (list 1)))) (println (empty? s))", &["lazy seq", "being realized"]);
}

#[test]
fn v6_reading_earlier_cells_of_oneself_is_not_re_entrancy() {
    // The check must not catch the knot it exists beside: `nats` reads the
    // cell BEHIND the one being realized.
    prints(
        "(def nats (lazy-seq (cons 0 (map inc nats))))
         (println (into [] (take 4 nats)))
         (def pows (lazy-seq (cons 1 (map (fn [x] (* 2 x)) pows))))
         (println (nth pows 10))",
        &["[0 1 2 3]", "1024"],
    );
}

// ============================================================================
// 7. Memory (§11; gate 18)
// ============================================================================

#[test]
fn v6_gate_18_a_realized_two_million_element_lazy_seq_is_dropped_without_overflow() {
    // About four nested releases per element, freed from the head (§11).
    prints_within(
        &format!(
            "{LAZY_FNS} {WALK}
             (def big (lrange 0 2000000))
             (println (walk-count big 0))
             (println (realized? big))
             (def big nil)
             (println :freed)"
        ),
        &["2000000", "true", ":freed"],
        LONG_TIMEOUT,
    );
}

#[test]
fn v6_a_realized_cached_view_is_dropped_without_overflow() {
    // The other chain shape: Cons cells whose tails are cells made by lazy-value.
    prints_within(
        "(def big (lazy-seq (map inc (range 1000000))))
         (println (count big))
         (def big nil)
         (println :freed)",
        &["1000000", ":freed"],
        LONG_TIMEOUT,
    );
}

// ============================================================================
// 8. `reduced`
// ============================================================================

#[test]
fn v6_reduce_over_an_infinite_lazy_seq_stops_at_reduced() {
    prints(
        &format!(
            "{LAZY_FNS}
             (println (reduce (fn [a x] (if (> x 3) (reduced a) (+ a x))) 0 (lfrom 0)))
             (println (reduce + 0 (take 5 (lfrom 1))))
             (println (some (fn [x] (> x 10)) (lfrom 0)))
             (println (into [] (take-while (fn [x] (< x 3)) (lazy-seq (range)))))"
        ),
        &["6", "15", "true", "[0 1 2]"],
    );
}
