//! Lazy sequences, phase V2 (`lazy-seqs.md` §5, §6, §11, §12; gates 4–10):
//! a sequence function handed a LAZY seq answers an uncached VIEW, and
//! `reduce` over a view is one loop over its source.
//!
//! This file is the lazy arm. A source here is lazy: `(range …)`, another
//! source, a view, or `(lazy coll)` over a list or vector. What the same
//! functions do when handed a list or vector directly (the eager arm, gates
//! 22–25) is in `lazy_eager.rs`. Where a test below passes a bare collection,
//! it asserts elements only, which are the same in both arms.
//!
//! What a view promises, and each has tests below:
//!   1. nothing runs when it is built;
//!   2. a traversal calls each function exactly once per element;
//!   3. a second traversal computes again (documented, so pinned);
//!   4. it has the elements Clojure's function has, over finite and infinite input;
//!   5. every consumer accepts it, and a reducing consumer never steps a cursor;
//!   6. it holds no element, so a pipeline runs in constant memory and stack.
//!
//! Tests named `guard_…` pass on the tree as it is and must keep passing.
//! Every other test fails until V2 lands. Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_views

mod common;
use common::lazy::*;

// ============================================================================
// 1. Nothing runs early (gate 4)
// ============================================================================

/// Every transformer of §12, built over counting functions. `xs` and `v`
/// are a list and a vector opted in with `(lazy …)`.
const TRANSFORMS: &[&str] = &[
    "(map cinc xs)",
    "(map cinc v)",
    "(map2 + (map cinc xs) (map cinc v))",
    "(filter ceven? xs)",
    "(filter ceven? v)",
    "(remove ceven? xs)",
    "(map cinc (filter ceven? xs))",
    "(filter ceven? (map cinc xs))",
    "(keep cinc xs)",
    "(keep-indexed (fn [i x] (cinc x)) xs)",
    "(map-indexed (fn [i x] (cinc x)) xs)",
    "(mapcat (fn [x] (list (cinc x))) xs)",
    "(concat (map cinc xs) (map cinc v))",
    "(take 2 (map cinc xs))",
    "(drop 2 (map cinc xs))",
    "(take-while ceven? xs)",
    "(drop-while ceven? xs)",
    "(take-nth 2 (map cinc xs))",
    "(interleave (map cinc xs) (map cinc v))",
    "(interpose 0 (map cinc xs))",
    "(partition 2 (map cinc xs))",
    "(partition-all 2 (map cinc xs))",
    "(partition-by ceven? xs)",
    "(distinct (map cinc xs))",
    "(dedupe (map cinc xs))",
    "(flatten (map cinc xs))",
    "(rest (map cinc xs))",
    "(cons 0 (map cinc xs))",
    "(tree-seq ceven? (fn [n] (map cinc xs)) 2)",
];

#[test]
fn v2_no_transformer_calls_anything_when_it_is_built() {
    let mut prog = format!("{COUNTERS} (def xs (lazy (list 1 2 3 4))) (def v (lazy [1 2 3 4]))\n");
    for (i, form) in TRANSFORMS.iter().enumerate() {
        prog.push_str(&format!("(def built{i} {form}) (println (+ @calls @pcalls))\n"));
    }
    let out = run(&prog);
    let lines = out.lines().unwrap_or_else(|| panic!("program did not run to its end: {}", out.describe()));
    assert_eq!(lines.len(), TRANSFORMS.len(), "{}", out.describe());
    let eager: Vec<String> = TRANSFORMS
        .iter()
        .zip(&lines)
        .filter(|(_, n)| n.as_str() != "0")
        .map(|(form, n)| format!("{form} had made {n} calls in total by the time it returned"))
        .collect();
    assert!(eager.is_empty(), "these did work when built:\n{}", eager.join("\n"));
}

#[test]
fn v2_first_of_a_view_computes_one_element() {
    // Gate 4: after (first (map f xs)) the count is 1. For filter it is the
    // elements up to the first match, and no further.
    prints(
        &format!(
            "{COUNTERS}
             (println (first (map cinc (lazy (list 1 2 3)))))
             (println @calls)
             (println (first (filter ceven? (lazy (list 1 3 4 5 6)))))
             (println @pcalls)
             (reset! calls 0) (reset! pcalls 0)
             (println (first (map cinc (filter ceven? (lazy (list 1 2 3 4))))))
             (println (str @calls \" \" @pcalls))
             (reset! calls 0) (reset! pcalls 0)
             (println (first (filter ceven? (map cinc (lazy (list 1 2 3 4))))))
             (println (str @calls \" \" @pcalls))"
        ),
        &["2", "1", "4", "3", "3", "1 2", "2", "1 1"],
    );
}

#[test]
fn v2_building_a_view_does_not_even_seq_its_source() {
    // §6: "(map f coll) allocates one record and calls nothing: not f, and
    // not (seq coll). That matters when coll is itself a view whose seq does work."
    // `Bag` is a user type made lazy by its one `IsLazy` row (§6 "Choosing the arm").
    prints(
        "(def seqs (atom 0))
         (deftype Bag [items])
         (extend-type Bag (Seqable Any) (seq [b] (do (swap! seqs inc) (seq (.items b)))))
         (extend-type Bag IsLazy (lazy? [b] true))
         (def m (map inc (Bag. (list 1 2 3))))
         (def f (filter even? (Bag. (list 1 2 3))))
         (def t (take 2 (Bag. (list 1 2 3))))
         (def c (concat (Bag. (list 1)) (Bag. (list 2))))
         (println @seqs)
         (println (first m))
         (println @seqs)
         (println (into [] f))
         (println (into [] t))
         (println (into [] c))",
        &["0", "2", "1", "[2]", "[1 2]", "[1 2]"],
    );
}

#[test]
fn v2_an_error_in_the_function_surfaces_where_the_view_is_consumed() {
    // A view runs its function when it is consumed, so that is where the
    // error is. (Over a bare list it surfaces where the `map` is written:
    // `lazy_eager.rs`.)
    let before = traps(
        "(def bad (map (fn [x] (first (rest (list x)))) (lazy (list 1 2))))
         (println :built)
         (println (first bad))",
        &["empty"],
    );
    assert!(before.iter().any(|l| l == ":built"), "the view must build without running its function: {before:?}");
}

// ============================================================================
// 2. Once per element per traversal (gate 5)
// ============================================================================

#[test]
fn guard_v2_a_full_reduce_calls_each_function_once_per_element() {
    prints(
        &format!(
            "{COUNTERS}
             (println (reduce + 0 (filter ceven? (map cinc (range 100)))))
             (println (str @calls \" \" @pcalls))"
        ),
        &["2550", "100 100"],
    );
}

#[test]
fn guard_v2_a_full_cursor_walk_calls_each_function_once_per_element() {
    // The same pipeline stepped with empty?/first/rest. Note what this rules
    // out: a filter cursor that tests (pred (first s)) while positioning and
    // then recomputes (first s) to answer `first` would call `cinc` twice for
    // every element that passes.
    prints(
        &format!(
            "{COUNTERS} {WALK}
             (println (walk-sum (filter ceven? (map cinc (range 100))) 0))
             (println (str @calls \" \" @pcalls))
             (reset! calls 0) (reset! pcalls 0)
             (println (walk-sum (map cinc (filter ceven? (range 100))) 0))
             (println (str @calls \" \" @pcalls))"
        ),
        &["2550", "100 100", "2500", "50 100"],
    );
}

#[test]
fn v2_each_transformer_calls_its_function_once_per_element_it_needs() {
    prints(
        &format!(
            "{COUNTERS}
             (println (into [] (remove ceven? (lazy (list 1 2 3 4)))))
             (println @pcalls) (reset! pcalls 0)
             (println (into [] (keep (fn [x] (if (ceven? x) x nil)) (lazy (list 1 2 3 4)))))
             (println @pcalls) (reset! pcalls 0)
             (println (into [] (map-indexed (fn [i x] (+ i (cinc x))) (lazy (list 1 2 3)))))
             (println @calls) (reset! calls 0)
             (println (into [] (mapcat (fn [x] (list x (cinc x))) (lazy (list 1 2 3)))))
             (println @calls) (reset! calls 0)
             (println (into [] (take-while ceven? (lazy (list 2 4 5 6 8)))))
             (println @pcalls) (reset! pcalls 0)
             (println (into [] (drop-while ceven? (lazy (list 2 4 5 6 8)))))
             (println @pcalls) (reset! pcalls 0)
             (println (into [] (map2 (fn [a b] (+ a (cinc b))) (lazy (list 1 2 3)) [10 20])))
             (println @calls)"
        ),
        &[
            "[1 3]", "4", "[2 4]", "4", "[2 4 6]", "3", "[1 2 2 3 3 4]", "3", "[2 4]", "3", "[5 6 8]", "3",
            "[12 23]", "2",
        ],
    );
}

#[test]
fn v2_printing_a_view_traverses_it_once() {
    prints(
        &format!(
            "{COUNTERS}
             (def m (map cinc (lazy (list 1 2 3))))
             (println m)
             (println @calls)
             (println (str m))
             (println @calls)"
        ),
        &["(2 3 4)", "3", "(2 3 4)", "6"],
    );
}

// ============================================================================
// 3. A view does not remember (gate 6, §5 "Where C differs from Clojure")
// ============================================================================

#[test]
fn v2_twice_is_twice() {
    // Gate 6 pins the documented behaviour, so that a change to it is a decision.
    prints(
        &format!(
            "{COUNTERS}
             (def s (map cinc (lazy (list 1 2 3))))
             (println (reduce + 0 s))
             (println @calls)
             (println (reduce + 0 s))
             (println @calls)
             (println (into [] s))
             (println @calls)"
        ),
        &["9", "3", "9", "6", "[2 3 4]", "9"],
    );
}

#[test]
fn v2_one_cursor_asked_for_first_twice_computes_twice() {
    // §6: "f runs … once per `first` on a given cursor."
    prints(
        &format!(
            "{COUNTERS}
             (def c (seq (map cinc (lazy (list 1 2 3)))))
             (println (first c))
             (println (first c))
             (println @calls)"
        ),
        &["2", "2", "2"],
    );
}

#[test]
fn v2_a_view_over_an_impure_function_is_not_equal_to_itself() {
    // Two traversals, two sets of values.
    prints(
        "(def k (atom 0))
         (def s (map (fn [x] (swap! k inc)) (range 3)))
         (println (= s s))
         (reset! k 0)
         (println (into [] s))
         (println (into [] s))",
        &["false", "[1 2 3]", "[4 5 6]"],
    );
}

#[test]
fn v2_doall_computes_once_and_answers_a_list() {
    // §12: doall on a view is a NEW list; the view stays a view (§5).
    prints(
        &format!(
            "{COUNTERS}
             (def s (map cinc (lazy (list 1 2 3))))
             (def d (doall s))
             (println @calls)
             (println (type d))
             (println d)
             (println (reduce + 0 d))
             (println (reduce + 0 d))
             (println @calls)
             (println (type s))
             (println (reduce + 0 s))
             (println @calls)"
        ),
        &["3", ":List", "(2 3 4)", "9", "9", "3", ":Mapped", "9", "6"],
    );
}

#[test]
fn v2_doall_answers_a_collection_as_itself_and_a_cursor_as_a_list() {
    // §12: "a collection is itself; a view or cursor is a new List".
    prints(
        "(println (type (doall (list 1 2))))
         (println (vector? (doall [1 2])))
         (println (doall [1 2]))
         (println (type (doall (range 3))))
         (println (doall (range 3)))
         (println (type (doall (filter even? (range 6)))))
         (println (type (doall (seq [1 2]))))
         (println (doall (take 3 (range))))
         (println (doall (map inc (list))))
         (println (type (doall (concat [1] [2]))))",
        &[":List", "true", "[1 2]", ":List", "(0 1 2)", ":List", ":List", "(0 1 2)", "()", ":List"],
    );
}

#[test]
fn guard_v2_dorun_and_run_traverse_for_effect_and_answer_nil() {
    // Today `dorun` is a no-op that relies on `map` having already run.
    prints(
        &format!(
            "{COUNTERS}
             (println (nil? (dorun (map cinc (list 1 2 3)))))
             (println @calls)
             (println (nil? (run! cinc (map cinc (list 1 2 3)))))
             (println @calls)
             (run! println (filter even? (range 5)))"
        ),
        &["true", "3", "true", "9", "0", "2", "4"],
    );
}

// ============================================================================
// 4. Each transformer has Clojure's elements, over finite and infinite input
// ============================================================================

#[test]
fn v2_map() {
    prints(
        "(println (map inc (list 1 2 3)))
         (println (map inc [1 2 3]))
         (println (map inc (list)))
         (println (map (fn [e] (nth e 1)) {:a 1}))
         (println (count (map identity \"abc\")))
         (println (reduce + 0 (map inc #{1 2 3})))
         (println (map (fn [x] [x (* x x)]) (range 3)))
         (println (take 3 (map inc (range))))
         (println (nth (map (fn [x] (* x x)) (range)) 100))
         (println (map inc (map inc (map inc [1 2]))))
         (println (map inc (lazy [1 2 3])))
         (println (list? (map inc (lazy (list 1 2)))))
         (println (list? (map inc (range 2))))",
        &[
            "(2 3 4)", "(2 3 4)", "()", "(1)", "3", "9", "([0 0] [1 1] [2 4])", "(1 2 3)", "10000", "(4 5)",
            "(2 3 4)", "false", "false",
        ],
    );
}

#[test]
fn v2_map2_walks_two_collections_and_stops_at_the_shorter() {
    // §12: the two-collection arity ships as `map2` until multi-arity defn lands.
    prints(
        "(println (map2 + [1 2 3] (list 10 20 30)))
         (println (map2 + [1 2 3] (list 10 20)))
         (println (map2 + (list) [1 2]))
         (println (map2 (fn [a b] [a b]) (range) [:a :b]))
         (println (take 3 (map2 + (range) (range))))
         (println (take 3 (map2 * (range) (iterate inc 10))))
         (println (reduce + 0 (map2 * [1 2 3] [4 5 6])))",
        &["(11 22 33)", "(11 22)", "()", "([0 :a] [1 :b])", "(0 2 4)", "(0 11 24)", "32"],
    );
}

#[test]
fn v2_filter_remove_keep() {
    prints(
        "(println (filter even? (range 7)))
         (println (filter even? [1 3 5]))
         (println (filter even? (list)))
         (println (remove even? (range 7)))
         (println (take 3 (filter even? (range))))
         (println (take 3 (remove even? (range))))
         (println (keep (fn [x] (if (even? x) (* x x) nil)) (range 6)))
         (println (keep (fn [x] (even? x)) (list 1 2)))
         (println (take 2 (keep (fn [x] (if (> x 4) x nil)) (range))))
         (println (keep-indexed (fn [i x] (if (odd? i) x nil)) (list :a :b :c :d)))
         (println (map-indexed (fn [i x] [i x]) (list :a :b)))
         (println (take 2 (map-indexed (fn [i x] (* i x)) (iterate inc 5))))
         (println (filter even? (filter (fn [x] (> x 2)) (range 9))))",
        &[
            "(0 2 4 6)", "()", "()", "(1 3 5)", "(0 2 4)", "(1 3 5)", "(0 4 16)", "(false true)", "(5 6)",
            "(:b :d)", "([0 :a] [1 :b])", "(0 6)", "(4 6 8)",
        ],
    );
}

#[test]
fn v2_mapcat_is_lazy_in_the_outer_and_the_inner_sequence() {
    // §6: "both the outer and the inner sequences may be infinite". Gate 10.
    prints(
        "(println (mapcat (fn [x] (list x x)) [1 2]))
         (println (mapcat (fn [x] (if (even? x) (list x) (list))) (range 6)))
         (println (mapcat (fn [x] (list)) (range 5)))
         (println (mapcat (fn [x] [x [x]]) (list 1 2)))
         (println (take 3 (mapcat (fn [x] (range)) (range))))
         (println (take 5 (mapcat (fn [x] (list x x)) (range))))
         (println (take 4 (mapcat (fn [x] (range x)) (range))))
         (println (first (mapcat (fn [x] (if (> x 100000) (list x) (list))) (range))))",
        &["(1 1 2 2)", "(0 2 4)", "()", "(1 [1] 2 [2])", "(0 1 2)", "(0 0 1 1 2)", "(0 0 1 0)", "100001"],
    );
}

#[test]
fn v2_concat_takes_any_number_of_collections_and_is_lazy_when_one_is() {
    // §12: over lists and vectors `concat` builds a list, as before; with a
    // lazy seq among its arguments it answers a view and walks nothing.
    prints(
        &format!(
            "{COUNTERS}
             (println (concat))
             (println (concat [1 2]))
             (println (concat [1] (list 2) (range 3 5)))
             (println (concat (list) [1] (list) [2] (list)))
             (println (concat (list) (list)))
             (println (take 3 (concat (range) [1])))
             (println (take 4 (concat [:a :b] (range))))
             (println (take 5 (concat [1] (concat [2] (concat [3] (range))))))
             (println (list? (concat (list 1) (list 2))))
             (println (list? (concat (list 1) (range 2))))
             (println (first (concat (list 1) (map cinc (lazy (list 1 2))))))
             (println @calls)
             (println (count (concat (range 3) (range 4))))"
        ),
        &[
            "()", "(1 2)", "(1 2 3 4)", "(1 2)", "()", "(0 1 2)", "(:a :b 0 1)", "(1 2 3 0 1)", "true", "false", "1",
            "0", "7",
        ],
    );
}

#[test]
fn v2_take_and_drop() {
    prints(
        "(println (take 2 (list 1 2 3)))
         (println (take 0 (list 1 2 3)))
         (println (take -1 [1 2]))
         (println (take 10 [1 2]))
         (println (take 3 (list)))
         (println (take 3 (range)))
         (println (take 2 (take 5 (range))))
         (println (drop 2 [1 2 3]))
         (println (drop 0 [1 2 3]))
         (println (drop 5 [1 2]))
         (println (drop -1 [1 2]))
         (println (first (drop 3 (range))))
         (println (take 2 (drop 1000000 (range))))
         (println (take 2 (drop 2 (map inc (range)))))
         (println (list? (take 2 (lazy (list 1 2 3)))))
         (println (take 2 (lazy (list 1 2 3))))",
        &[
            "(1 2)", "()", "()", "(1 2)", "()", "(0 1 2)", "(0 1)", "(3)", "(1 2 3)", "()", "(1 2)", "3",
            "(1000000 1000001)", "(3 4)", "false", "(1 2)",
        ],
    );
}

#[test]
fn v2_take_never_steps_its_source_past_the_last_element_it_yields() {
    // Clojure's promise for `take` of an infinite pipeline. A take cursor
    // that advances its source in `rest` before knowing another element is
    // wanted makes the first line hang: after 5 there is no further match.
    prints(
        "(println (take 1 (filter (fn [x] (= x 5)) (range))))
         (println (into [] (take 1 (filter (fn [x] (= x 5)) (range)))))
         (println (count (take 1 (filter (fn [x] (= x 5)) (range)))))
         (println (first (take 1 (drop-while (fn [x] (< x 5)) (filter (fn [x] (<= x 5)) (range))))))
         (println (take 2 (take-while (fn [x] (< x 9)) (filter (fn [x] (< x 2)) (range)))))",
        &["(5)", "[5]", "1", "5", "(0 1)"],
    );
}

#[test]
fn v2_take_computes_exactly_the_elements_it_yields() {
    // The same rule, counted: taking 2 from a map calls f twice, and taking
    // one match from a filter stops testing at that match.
    prints(
        &format!(
            "{COUNTERS}
             (println (take 2 (map cinc (lazy (list 1 2 3 4)))))
             (println @calls)
             (println (take 1 (filter ceven? (lazy (list 1 2 3 4 6)))))
             (println @pcalls)
             (reset! calls 0)
             (println (take 2 (iterate cinc 0)))
             (println @calls)"
        ),
        &["(2 3)", "2", "(2)", "2", "(0 1)", "1"],
    );
}

#[test]
fn v2_take_while_drop_while_take_nth() {
    prints(
        &format!(
            "{COUNTERS}
             (println (take-while (fn [x] (< x 3)) (range)))
             (println (take-while even? (list 1 2 4)))
             (println (take-while even? (list 2 4)))
             (println (take-while ceven? (list 2 4 5 6 8)))
             (println @pcalls)
             (println (drop-while (fn [x] (< x 3)) (range 6)))
             (println (drop-while even? (list 2 4)))
             (println (take 2 (drop-while (fn [x] (< x 1000000)) (range))))
             (println (take-nth 2 (range 7)))
             (println (take-nth 1 [1 2 3]))
             (println (take 3 (take-nth 10 (range))))
             (println (take-nth 3 (list)))"
        ),
        &[
            "(0 1 2)", "()", "(2 4)", "(2 4)", "3", "(3 4 5)", "()", "(1000000 1000001)", "(0 2 4 6)", "(1 2 3)",
            "(0 10 20)", "()",
        ],
    );
}

#[test]
fn v2_interleave_and_interpose() {
    prints(
        "(println (interleave [1 2 3] (list :a :b)))
         (println (interleave (list) [1 2]))
         (println (take 4 (interleave (range) (repeat :x))))
         (println (take 4 (interleave (range) (map inc (range)))))
         (println (interpose 0 [1 2 3]))
         (println (interpose 0 [1]))
         (println (interpose 0 (list)))
         (println (take 4 (interpose :s (range))))
         (println (count (interpose 0 (range 6))))",
        &["(1 :a 2 :b)", "()", "(0 :x 1 :x)", "(0 1 1 2)", "(1 0 2 0 3)", "(1)", "()", "(0 :s 1 :s)", "11"],
    );
}

#[test]
fn v2_partition_family() {
    prints(
        "(println (partition 2 (range 5)))
         (println (partition 2 1 (range 4)))
         (println (partition 3 (range 2)))
         (println (partition-all 2 (range 5)))
         (println (partition-all 3 (list)))
         (println (partition-by odd? (list 1 1 2 4 3)))
         (println (partition-by identity (list)))
         (println (take 2 (partition 2 (range))))
         (println (take 2 (partition-all 3 (range))))
         (println (first (partition-by (fn [x] (quot x 3)) (range))))
         (println (take 2 (partition-by (fn [x] (quot x 2)) (range))))
         (println (count (partition 2 (range 7))))
         (println (map count (partition-all 4 (range 6))))",
        &[
            "((0 1) (2 3))", "((0 1) (1 2) (2 3))", "()", "((0 1) (2 3) (4))", "()", "((1 1) (2 4) (3))", "()",
            "((0 1) (2 3))", "((0 1 2) (3 4 5))", "(0 1 2)", "((0 1) (2 3))", "3", "(4 2)",
        ],
    );
}

#[test]
fn v2_distinct_and_dedupe_keep_their_state_in_the_cursor() {
    // §12: "In the lazy arm the state lives in the cursor, built fresh by
    // each `seq`, so two traversals do not share it."
    prints(
        "(def d (distinct (lazy (list 1 2 1 3 2 4))))
         (println d)
         (println d)
         (println (into [] d))
         (def a (seq d))
         (def b (seq d))
         (println (first (rest (rest a))))
         (println (into [] b))
         (println (into [] (rest a)))
         (println (take 3 (distinct (cycle [1 2 3]))))
         (println (take 3 (distinct (map (fn [x] (quot x 2)) (range)))))
         (def u (dedupe (lazy (list 1 1 2 2 1 1))))
         (println u)
         (println u)
         (println (take 3 (dedupe (map (fn [x] (quot x 2)) (range)))))
         (println (dedupe (list)))
         (println (distinct (list)))",
        &[
            "(1 2 3 4)", "(1 2 3 4)", "[1 2 3 4]", "3", "[1 2 3 4]", "[2 3 4]", "(1 2 3)", "(0 1 2)", "(1 2 1)",
            "(1 2 1)", "(0 1 2)", "()", "()",
        ],
    );
}

#[test]
fn v2_flatten_and_tree_seq() {
    prints(
        "(println (flatten (list 1 (list 2 (list 3)) 5)))
         (println (flatten (list)))
         (println (flatten (list (list) (list (list)))))
         (println (take 3 (flatten (map (fn [x] (list x (list x))) (range)))))
         (println (tree-seq vector? seq [1 [2 3]]))
         (println (first (tree-seq (fn [n] true) (fn [n] (range)) 0)))
         (println (take 4 (tree-seq (fn [n] true) (fn [n] (list (+ n 1))) 0)))
         (println (take 3 (tree-seq (fn [n] true) (fn [n] (list (* 2 n) (+ 1 (* 2 n)))) 1)))",
        &["(1 2 3 5)", "()", "()", "(0 0 1)", "([1 [2 3]] 1 [2 3] 2 3)", "0", "(0 1 2 3)", "(1 2 4)"],
    );
}

#[test]
fn v2_rest_of_a_list_is_a_list_and_rest_of_a_view_is_a_cursor() {
    // §12: "`rest` on a List is a List, as today; on a view it is a cursor."
    prints(
        &format!(
            "{COUNTERS}
             (println (type (rest (list 1 2 3))))
             (println (list? (rest (map inc (lazy [1 2 3])))))
             (println (rest (map inc (lazy [1 2 3]))))
             (println (rest (rest (map inc (lazy [1 2 3])))))
             (println (empty? (rest (map inc (lazy [1])))))
             (println (rest (filter even? (range 7))))
             (println (first (rest (map cinc (lazy (list 1 2 3))))))
             (println @calls)
             (println (next (map inc (lazy [1]))))
             (println (second (map inc (lazy [1 2]))))"
        ),
        &[":List", "false", "(3 4)", "(4)", "true", "(2 4 6)", "3", "1", "nil", "3"],
    );
}

#[test]
fn guard_v2_what_cannot_be_lazy_consumes_its_argument_and_answers_a_list() {
    // §12: reverse, sort, sort-by. (`shuffle` is named there too; the prelude has none.)
    prints(
        "(println (reverse (map inc [1 2 3])))
         (println (type (reverse (map inc [1 2 3]))))
         (println (sort (filter odd? (list 5 2 3 1))))
         (println (type (sort (map inc [3 1 2]))))
         (println (sort-by (fn [x] (- 0 x)) (range 4)))
         (println (type (sort-by identity (range 4))))",
        &["(4 3 2)", ":List", "(1 3 5)", ":List", "(3 2 1 0)", ":List"],
    );
}

// ============================================================================
// 5. Everything is a seq (gate 10): consumers, count, =, nth, printing
// ============================================================================

#[test]
fn v2_gate_10_everything_is_a_seq() {
    prints(
        "(println (= (map inc (range 2)) (list 1 2)))
         (println (= (map inc [1 2]) (list 2 3)))
         (println (count (map inc (range 2))))
         (println (filter even? (range 6)))
         (println (map inc (cons 1 (seq [2 3]))))
         (println (cons 1 [2 3]))
         (println (cons 1 2))
         (println (take 3 (mapcat (fn [x] (range)) (range))))",
        &["true", "true", "2", "(0 2 4)", "(2 3 4)", "(1 2 3)", "(1 . 2)", "(0 1 2)"],
    );
}

#[test]
fn v2_count_is_the_number_of_elements_never_the_number_of_fields() {
    // §12: deftype's automatic Counted row answers the field count, so every
    // view and cursor needs its own.
    let cases: &[(&str, &str)] = &[
        ("(map inc r)", "6"),
        ("(seq (map inc r))", "6"),
        ("(rest (map inc r))", "5"),
        ("(map2 + r r)", "6"),
        ("(filter even? r)", "3"),
        ("(seq (filter even? r))", "3"),
        ("(rest (filter even? r))", "2"),
        ("(remove even? r)", "3"),
        ("(keep (fn [x] (if (> x 3) x nil)) r)", "2"),
        ("(keep-indexed (fn [i x] (if (> i 3) x nil)) r)", "2"),
        ("(map-indexed (fn [i x] i) r)", "6"),
        ("(mapcat (fn [x] (list x x)) r)", "12"),
        ("(concat)", "0"),
        ("(concat r)", "6"),
        ("(concat r r r)", "18"),
        ("(take 4 r)", "4"),
        ("(take 9 r)", "6"),
        ("(take 0 r)", "0"),
        ("(drop 4 r)", "2"),
        ("(drop 9 r)", "0"),
        ("(take-while (fn [x] (< x 2)) r)", "2"),
        ("(drop-while (fn [x] (< x 2)) r)", "4"),
        ("(take-nth 2 r)", "3"),
        ("(interleave r r)", "12"),
        ("(interpose 0 r)", "11"),
        ("(partition 2 r)", "3"),
        ("(partition-all 4 r)", "2"),
        ("(partition-by (fn [x] (quot x 4)) r)", "2"),
        ("(distinct (concat r r))", "6"),
        ("(dedupe (list 1 1 2))", "2"),
        ("(flatten (list 1 (list 2 3)))", "3"),
        ("(cons 0 (map inc r))", "7"),
        ("(map inc (list))", "0"),
        ("(filter even? (list 1 3))", "0"),
    ];
    let mut prog = String::from("(def r (range 6))\n");
    for (form, _) in cases {
        prog.push_str(&format!("(println (count {form}))\n"));
    }
    let out = run(&prog);
    let lines = out.lines().unwrap_or_else(|| panic!("program did not run to its end: {}", out.describe()));
    let wrong: Vec<String> = cases
        .iter()
        .zip(&lines)
        .filter(|((_, want), got)| got.as_str() != *want)
        .map(|((form, want), got)| format!("(count {form}) is {got}, expected {want}"))
        .collect();
    assert!(wrong.is_empty() && lines.len() == cases.len(), "{}\n{}", wrong.join("\n"), out.describe());
}

#[test]
fn v2_count_of_a_map_over_a_counted_source_calls_nothing() {
    // §12: "views whose length is their source's (Mapped over a Counted
    // source, Taken) answer in O(1)". A billion elements proves the O(1).
    prints(
        &format!(
            "{COUNTERS}
             (println (count (map cinc (lazy [1 2 3]))))
             (println (count (map cinc (range 1000000000))))
             (println (count (take 5 (map cinc (range 1000000000)))))
             (println (count (take 5000 (range 1000000000))))
             (println @calls)"
        ),
        &["3", "1000000000", "5", "5000", "0"],
    );
}

#[test]
fn v2_views_are_equal_by_their_elements() {
    // §12 "=": steps both sides and stops at the first difference.
    prints(
        &format!(
            "{COUNTERS}
             (println (= (map inc [1 2]) [2 3]))
             (println (= [2 3] (map inc [1 2])))
             (println (= (map inc [1 2]) (map inc (list 1 2))))
             (println (= (filter even? (range 5)) (list 0 2 4)))
             (println (= (take 3 (range)) [0 1 2]))
             (println (= (concat [1] [2]) (list 1 2)))
             (println (= (map inc [1 2]) [2 3 4]))
             (println (= (map inc [1 2 3]) [2 3]))
             (println (= (map inc (list)) (list)))
             (println (= (map inc (range)) [1 2 3]))
             (println (= [1 2 3] (map inc (range))))
             (println (!= (map inc [1 2]) [2 3]))
             (println (= (map cinc (lazy (list 1 2 3 4))) (list 2 99 4 5)))
             (println (<= @calls 2))
             (println (= (partition 2 (range 4)) (list (list 0 1) (list 2 3))))
             (println (= (map inc [1 2]) \"23\"))
             (println (= (map inc [1 2]) nil))"
        ),
        &[
            "true", "true", "true", "true", "true", "true", "false", "false", "true", "false", "false", "false",
            "false", "true", "true", "false", "false",
        ],
    );
}

#[test]
fn v2_nth_last_second_walk_a_view() {
    // §12 "nth": views are not Indexed; the derived walk.
    prints(
        "(println (nth (map inc (range)) 5))
         (println (nth (filter even? (range)) 3))
         (println (nth (map inc [1 2]) 0))
         (println (nth (map inc [1]) 5 :none))
         (println (last (map inc [1 2 3])))
         (println (last (filter even? (range 9))))
         (println (second (filter odd? (range))))",
        &["6", "6", "2", ":none", "4", "8", "3"],
    );
}

#[test]
fn guard_v2_nth_past_the_end_of_a_view_traps() {
    traps("(println (nth (map inc [1 2]) 7))", &[]);
}

#[test]
fn guard_v2_first_of_an_empty_view_traps() {
    traps("(println (first (filter even? (list 1 3))))", &["empty"]);
}

#[test]
fn v2_reducing_consumers_accept_a_view() {
    prints(
        "(println (reduce + 0 (map inc (list 1 2 3))))
         (println (reduce (fn [acc x] (conj acc x)) [] (filter even? (range 5))))
         (println (into [] (map inc (list 1 2))))
         (println (vector? (into [] (map inc (list 1 2)))))
         (println (count (into #{} (map (fn [x] (rem x 3)) (range 10)))))
         (println (get (into {} (map (fn [x] [x (* x x)]) (range 4))) 3))
         (println (into (list) (map inc [1 2 3])))
         (println (mapv inc (filter even? (range 5))))
         (println (filterv even? (map inc (range 5))))
         (println (get (frequencies (map (fn [x] (rem x 2)) (range 5))) 0))
         (println (count (get (group-by even? (map inc (range 4))) true)))
         (println (some (fn [x] (> x 3)) (map inc (range 5))))
         (println (some (fn [x] (> x 30)) (map inc (range 5))))
         (println (every? even? (map (fn [x] (* 2 x)) (range 5))))
         (println (every? (fn [x] (< x 5)) (range)))
         (println (some (fn [x] (> x 1000)) (range)))
         (println (any even? (map inc (list 1 3))))
         (println (all even? (map inc (list 1 2))))
         (println (sum (map inc (list 1 2 3))))",
        &[
            "9", "[0 2 4]", "[2 3]", "true", "3", "9", "(4 3 2)", "[1 3 5]", "[2 4]", "3", "2", "true", "nil",
            "true", "false", "true", "true", "false", "9",
        ],
    );
}

#[test]
fn v2_a_view_prints_as_its_elements_everywhere() {
    // §12 "Printing": through a Show row, so println, str and nesting agree.
    prints(
        "(println (map inc [1 2]))
         (println (str (map inc [1 2])))
         (println (str \"v=\" (filter even? (range 5)) \";\"))
         (println [(map inc [1]) (filter even? (list 1))])
         (println (list (take 2 (range)) (concat [1] [2])))
         (println {:k (map inc [1 2])})
         (println (map inc (list)))
         (println (seq (map inc [1 2])))
         (println (rest (map inc [1 2])))
         (println (map (fn [x] (map inc (range x))) (range 3)))",
        &[
            "(2 3)", "(2 3)", "v=(0 2 4);", "[(2) ()]", "((0 1) (1 2))", "{:k (2 3)}", "()", "(2 3)", "(3)",
            "(() (1) (1 2))",
        ],
    );
}

#[test]
fn guard_v2_a_view_is_an_immutable_value() {
    // Reading one end of a view, or a cursor into it, changes nothing about it.
    prints(
        "(def v (map inc [1 2 3]))
         (def c (seq v))
         (def c2 (rest c))
         (println (first v))
         (println (first c2))
         (println (first c))
         (println (first v))
         (println (into [] c2))
         (println (into [] c))
         (println (into [] v))
         (println (empty? v))
         (println (empty? (map inc (list))))",
        &["2", "3", "2", "2", "[3 4]", "[2 3 4]", "[2 3 4]", "false", "true"],
    );
}

#[test]
fn v2_views_are_records_with_these_names() {
    // The names are the proposal's (§6). One test pins them, so a rename
    // shows up here and nowhere else. `inferred-type` answering the record
    // is §10: "inferred-type answers 'is this lazy?' as data".
    prints(
        "(println (type (map inc (lazy [1]))))
         (println (type (seq (map inc (lazy [1])))))
         (println (type (filter even? (range 2))))
         (println (type (seq (filter even? (range 2)))))
         (println (type (take 1 (range))))
         (println (type (concat (range 1) [2])))
         (println (type (lazy [1])))
         (println (get (inferred-type (map inc (range 2))) :type))
         (println (get (inferred-type (filter even? (lazy (list 1 2)))) :type))
         (println (list? (map inc (lazy (list 1)))))
         (println (vector? (map inc (lazy [1]))))",
        &[
            ":Mapped", ":MappedSeq", ":Filtered", ":FilteredSeq", ":Taken", ":Concat", ":Lazy", "Mapped", "Filtered",
            "false", "false",
        ],
    );
}

#[test]
fn v2_no_chunking_first_of_a_view_over_a_vector_runs_its_function_once() {
    // §13, and §5: Clojure runs f 32 times here.
    prints(
        &format!(
            "{COUNTERS}
             (def big (into [] (range 100)))
             (println (first (map cinc (lazy big))))
             (println @calls)
             (println (first (filter ceven? (lazy big))))
             (println @pcalls)
             (println (chunked-seq? big))
             (println (chunked-seq? (seq big)))
             (println (chunked-seq? (range 100)))
             (println (chunked-seq? (map inc big)))"
        ),
        &["1", "1", "0", "1", "false", "false", "false", "false"],
    );
}

#[test]
fn guard_v2_the_chunk_functions_are_not_defined() {
    // §13 "Decision": chunked-seq? exists and answers false; the chunk-* names do not exist.
    traps("(println (chunk-first (seq [1 2 3])))", &["chunk-first"]);
}

// ============================================================================
// 6. Fusion (§6 "reduce over a view is a loop over the source", gate 9)
// ============================================================================

/// `(expression, printed value, probe report)`: the expression consumes a
/// pipeline over `Src` by reducing, so the source's own loop must run and its
/// cursor must never be stepped. `Src` is lazy here (`LAZY_PROBE`).
const FUSED: &[(&str, &str, &str)] = &[
    ("(reduce + 0 (map inc (Src. 0 10)))", "55", "steps=0 reductions=1"),
    ("(reduce + 0 (filter even? (Src. 0 10)))", "20", "steps=0 reductions=1"),
    ("(reduce + 0 (filter even? (map inc (Src. 0 10))))", "30", "steps=0 reductions=1"),
    ("(reduce + 0 (map inc (filter even? (map inc (Src. 0 10)))))", "35", "steps=0 reductions=1"),
    ("(reduce + 0 (remove even? (Src. 0 10)))", "25", "steps=0 reductions=1"),
    ("(reduce + 0 (keep (fn [x] (if (even? x) x nil)) (Src. 0 10)))", "20", "steps=0 reductions=1"),
    ("(reduce + 0 (map-indexed (fn [i x] (* i x)) (Src. 0 4)))", "14", "steps=0 reductions=1"),
    ("(reduce + 0 (mapcat (fn [x] (list x x)) (Src. 0 4)))", "12", "steps=0 reductions=1"),
    ("(reduce + 0 (concat (map inc (Src. 0 3)) (Src. 0 3)))", "9", "steps=0 reductions=2"),
    ("(count (filter even? (Src. 0 10)))", "5", "steps=0 reductions=1"),
    ("(into [] (map inc (Src. 0 3)))", "[1 2 3]", "steps=0 reductions=1"),
    ("(into (list) (map inc (Src. 0 3)))", "(3 2 1)", "steps=0 reductions=1"),
    ("(mapv inc (Src. 0 3))", "[1 2 3]", "steps=0 reductions=1"),
    ("(filterv even? (Src. 0 5))", "[0 2 4]", "steps=0 reductions=1"),
    ("(doall (map inc (Src. 0 3)))", "(1 2 3)", "steps=0 reductions=1"),
    ("(nil? (dorun (map inc (Src. 0 3))))", "true", "steps=0 reductions=1"),
    ("(nil? (run! (fn [x] x) (map inc (Src. 0 3))))", "true", "steps=0 reductions=1"),
    ("(get (frequencies (map even? (Src. 0 5))) true)", "3", "steps=0 reductions=1"),
    ("(count (get (group-by even? (map inc (Src. 0 5))) true))", "2", "steps=0 reductions=1"),
    ("(sum (map inc (Src. 0 4)))", "10", "steps=0 reductions=1"),
];

/// The transformers that carry state through one source. §14, V2: "Views and
/// cursors for every transformer in §12, with their Reducible rows in the
/// same change." Kept apart from `FUSED` so that the two sets fail separately.
const FUSED_STATEFUL: &[(&str, &str, &str)] = &[
    ("(reduce + 0 (drop 2 (Src. 0 5)))", "9", "steps=0 reductions=1"),
    ("(reduce + 0 (drop-while (fn [x] (< x 3)) (Src. 0 5)))", "7", "steps=0 reductions=1"),
    ("(reduce + 0 (take-nth 2 (Src. 0 5)))", "6", "steps=0 reductions=1"),
    ("(reduce + 0 (distinct (map (fn [x] (quot x 2)) (Src. 0 6))))", "3", "steps=0 reductions=1"),
    ("(reduce + 0 (dedupe (map (fn [x] (quot x 2)) (Src. 0 6))))", "3", "steps=0 reductions=1"),
    ("(reduce + 0 (interpose 10 (Src. 0 3)))", "23", "steps=0 reductions=1"),
];

#[track_caller]
fn assert_fused(table: &[(&str, &str, &str)], preamble: &str) {
    let mut prog = String::from(preamble);
    for (expr, _, _) in table {
        prog.push_str(&format!("(probe-reset) (println {expr}) (println (probe))\n"));
    }
    let out = run(&prog);
    let lines = out.lines().unwrap_or_else(|| panic!("program did not run to its end: {}", out.describe()));
    assert_eq!(lines.len(), table.len() * 2, "{}", out.describe());
    let mut wrong = Vec::new();
    for (i, (expr, value, probe)) in table.iter().enumerate() {
        let (got_value, got_probe) = (&lines[2 * i], &lines[2 * i + 1]);
        if got_value != value {
            wrong.push(format!("{expr}\n    answered {got_value}, expected {value}"));
        }
        if got_probe != probe {
            wrong.push(format!("{expr}\n    consumed its source with {got_probe}, expected {probe}"));
        }
    }
    assert!(wrong.is_empty(), "not fused:\n{}", wrong.join("\n"));
}

#[test]
fn v2_a_reducing_consumer_runs_the_sources_own_loop() {
    assert_fused(FUSED, LAZY_PROBE);
}

#[test]
fn v2_stateful_transformers_reduce_through_their_source_too() {
    assert_fused(FUSED_STATEFUL, LAZY_PROBE);
}

#[test]
fn v2_a_cursor_reduces_over_its_remaining_source() {
    // §6: "A cursor (MappedSeq, FilteredSeq) gets the same row over its
    // remaining source, so (reduce + 0 (rest (map f xs))) is fused too."
    // One step to get past the head, then the source's loop.
    prints(
        &format!(
            "{LAZY_PROBE}
             (println (reduce + 0 (rest (map inc (Src. 0 10)))))
             (println (<= @steps 1))
             (println @reductions)
             (probe-reset)
             (println (reduce + 0 (seq (filter even? (map inc (Src. 0 10))))))
             (println @reductions)"
        ),
        &["54", "true", "1", "30", "1"],
    );
}

#[test]
fn v2_a_stepping_consumer_walks_the_cursor_and_does_not_reduce() {
    // The other half of the rule "fusion applies only when the consumer
    // reduces" (§3.2): `first` over a huge source must not run its loop.
    prints(
        &format!(
            "{LAZY_PROBE}
             (println (first (map inc (Src. 0 1000000000))))
             (println @reductions)
             (println (first (filter (fn [x] (> x 3)) (Src. 0 1000000000))))
             (println @reductions)"
        ),
        &["1", "0", "4", "0"],
    );
}

#[test]
fn v2_fusion_allocates_no_cursor() {
    // Gate 9: allocation count per element under GC_DEBUG, against the cursor
    // walk as the control that must show one. The process total is dominated
    // by compiling the prelude, so each side is measured as the growth from
    // n to 2n elements.
    const N: u64 = 100_000;
    let fused = |n: u64| format!("(println (reduce + 0 (filter even? (map inc (range {n})))))");
    let walk = |n: u64| format!("{WALK} (println (walk-sum (filter even? (map inc (range {n}))) 0))");
    let per_element = |prog: &dyn Fn(u64) -> String| {
        let a = alloc_count(&prog(N), LONG_TIMEOUT);
        let b = alloc_count(&prog(2 * N), LONG_TIMEOUT);
        (b as f64 - a as f64) / N as f64
    };
    let fused_allocs = per_element(&fused);
    let walk_allocs = per_element(&walk);
    // The walk builds at least a Range, a MappedSeq and (for half the
    // elements) a FilteredSeq per step that the fused loop does not.
    assert!(
        walk_allocs - fused_allocs >= 2.0,
        "the fused reduce allocates {fused_allocs:.2} per element and the cursor walk {walk_allocs:.2}: \
         a fused pipeline must allocate at least two cursors per element fewer"
    );
}

// ============================================================================
// 7. Memory and stack (§11; gates 7, 8)
// ============================================================================

#[test]
fn v2_a_fused_pipeline_runs_in_constant_memory() {
    // Gate 8: max RSS flat between 1M and 10M, with a positive control that retains.
    let pipeline = |n: u64| format!("(println (reduce + 0 (filter even? (map inc (range {n})))))");
    let retains = |n: u64| format!("(def kept (into [] (range {n}))) (println (count kept))");

    let small = max_rss_bytes(&pipeline(1_000_000), LONG_TIMEOUT);
    let large = max_rss_bytes(&pipeline(10_000_000), LONG_TIMEOUT);
    let kept_small = max_rss_bytes(&retains(1_000_000), LONG_TIMEOUT);
    let kept_large = max_rss_bytes(&retains(5_000_000), LONG_TIMEOUT);

    assert!(
        kept_large > kept_small + 16 * 1024 * 1024,
        "the control did not retain, so this measurement cannot see retention: \
         {kept_small} bytes at 1M, {kept_large} at 5M"
    );
    assert!(
        (large as f64) < (small as f64) * 1.25,
        "the pipeline retains memory: {small} bytes at 1M elements, {large} at 10M"
    );
}

#[test]
fn v2_a_fused_pipeline_gives_the_right_answer_at_ten_million() {
    prints_within(
        "(println (reduce + 0 (filter even? (map inc (range 10000000)))))",
        &["25000005000000"],
        LONG_TIMEOUT,
    );
}

#[test]
fn v2_a_held_view_retains_nothing() {
    // §11: "A def'd view, or a view whose head a caller holds for the whole
    // walk, retains nothing either." Clojure's head-retention hazard, absent.
    let held = |n: u64| {
        format!(
            "{WALK}
             (def held (filter even? (map inc (range {n}))))
             (println (walk-count held 0))
             (println (walk-count held 0))"
        )
    };
    let small = max_rss_bytes(&held(200_000), LONG_TIMEOUT);
    let large = max_rss_bytes(&held(2_000_000), LONG_TIMEOUT);
    assert!(
        (large as f64) < (small as f64) * 1.25,
        "walking a held view retains what it walked: {small} bytes at 200k, {large} at 2M"
    );
}

#[test]
fn v2_a_long_run_of_rejected_elements_uses_constant_stack() {
    // Gate 7, and its relatives: every skip is a loop (§6, filter-skip).
    prints_within(
        "(println (first (filter (fn [x] (> x 2000000)) (range))))
         (println (first (remove (fn [x] (< x 2000000)) (range))))
         (println (first (keep (fn [x] (if (> x 2000000) x nil)) (range))))
         (println (first (drop-while (fn [x] (< x 2000000)) (range))))
         (println (first (drop 2000000 (range))))
         (println (nth (map inc (range)) 2000000))
         (println (first (rest (dedupe (map (fn [x] (quot x 2000000)) (range))))))
         (println (first (rest (distinct (map (fn [x] (quot x 2000000)) (range))))))
         (println (first (rest (filter (fn [x] (= 0 (rem x 2000000))) (range)))))",
        &["2000001", "2000000", "2000001", "2000000", "2000000", "2000001", "1", "1", "2000000"],
        LONG_TIMEOUT,
    );
}

#[test]
fn v2_building_a_collection_from_a_long_pipeline_is_a_loop() {
    // Every consumer that builds a collection from a LAZY pipeline does it by
    // reducing, so a million elements need no deep recursion. (The eager arm
    // keeps its recursive helpers: §16, open question 6.)
    prints_within(
        "(println (count (doall (map inc (range 1000000)))))
         (println (count (into [] (filter even? (range 1000000)))))
         (println (count (mapv inc (range 1000000))))
         (println (count (into (list) (take 1000000 (range)))))
         (println (count (reverse (range 1000000))))
         (println (count (doall (concat (range 500000) (range 500000)))))
         (println (count (doall (mapcat (fn [x] (list x x)) (range 500000)))))",
        &["1000000", "500000", "1000000", "1000000", "1000000", "1000000", "1000000"],
        LONG_TIMEOUT,
    );
}

// ============================================================================
// 8. Interpreter mode (§12): eager lists stay, the lazy forms are an honest error
// ============================================================================

#[test]
fn guard_v2_the_interpreter_keeps_its_eager_sequence_functions() {
    let out = Run { args: &["--interpreter"], ..Run::new(
        "(println (map (fn [x] (+ x 1)) (list 1 2 3)))
         (println (filter (fn [x] (> x 1)) (list 1 2 3)))
         (println (take 2 (list 1 2 3)))",
    ) }
    .go();
    check_lines("--interpreter", &out, &["(2 3 4)", "(2 3)", "(1 2)"]);
}

#[test]
fn guard_v2_the_interpreter_answers_an_error_for_the_lazy_forms() {
    // "lazy-seq and the infinite sources answer the same honest error the
    // protocol forms do": an error and exit code 1, never a hang or a crash.
    for src in ["(println (take 2 (range)))", "(println (first (iterate (fn [x] x) 0)))", "(println (lazy-seq (list 1)))"] {
        let out = Run { args: &["--interpreter"], ..Run::new(src) }.go();
        assert!(out.code == Some(1), "`{src}` under --interpreter: {}", out.describe());
    }
}
