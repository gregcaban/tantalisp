//! Lazy sequences, phase V2, the EAGER arm and the choice between the two
//! (`lazy-seqs.md` §5 "Decision: C" and "The rules C needs", §6 "Choosing the
//! arm" and "The eager arm"; gates 22–25).
//!
//! A sequence function is lazy when its argument is. This file pins the other
//! half: handed a list, vector, string, map or set, it does all its work at
//! once and answers a typed list, as it does today; laziness spreads only in
//! the documented directions; and `(lazy coll)` is how a caller opts in.
//!
//! Tests named `guard_…` pass on the tree as it is and must keep passing:
//! they are what "the eager arm is unchanged" means. Every other test fails
//! until V2 lands. Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_eager

mod common;
use common::lazy::*;

// ============================================================================
// 1. The eager arm is unchanged (gate 22)
// ============================================================================

#[test]
fn guard_v2_over_a_list_or_vector_a_sequence_function_runs_at_once_and_once() {
    // Gate 22: "after (map f (list 1 2 3)) the count is 3, and reducing the
    // result twice leaves it at 3." The mirror image of gates 4 and 6.
    prints(
        &format!(
            "{COUNTERS}
             (def m (map cinc (list 1 2 3)))
             (println @calls)
             (println (reduce + 0 m))
             (println (reduce + 0 m))
             (println @calls)
             (def f (filter ceven? [1 2 3 4]))
             (println @pcalls)
             (println (into [] f))
             (println (count f))
             (println @pcalls)
             (reset! calls 0)
             (def t (take 2 (map cinc [1 2 3])))
             (println @calls)
             (println t)
             (println @calls)"
        ),
        &["3", "9", "9", "3", "4", "[2 4]", "2", "4", "3", "(2 3)", "3"],
    );
}

#[test]
fn guard_v2_an_eager_result_is_a_list() {
    // §5: "(list? (map inc [1])) is true" where Clojure answers false.
    prints(
        "(println (list? (map inc [1 2])))
         (println (type (map inc (list 1 2))))
         (println (type (filter even? (list 1 2))))
         (println (type (take 1 [1 2])))
         (println (type (drop 1 (list 1 2))))
         (println (type (concat [1] (list 2))))
         (println (type (mapcat (fn [x] (list x x)) [1 2])))
         (println (type (remove even? [1 2])))
         (println (type (distinct (list 1 1))))
         (println (type (map inc \"\")))
         (println (type (map (fn [e] e) {:a 1})))
         (println (type (filter even? #{1 2})))",
        &["true", ":List", ":List", ":List", ":List", ":List", ":List", ":List", ":List", ":List", ":List", ":List"],
    );
}

#[test]
fn guard_v2_an_eager_pipeline_over_a_list_keeps_its_element_type() {
    // Gate 22, and the reason for the decision (§5): inferred collection
    // element types survive a pipeline with no new compiler work.
    prints(
        "(println (get (inferred-type (map inc (list 1 2 3))) :type))
         (println (get (inferred-type (filter even? (list 1 2 3))) :type))
         (println (get (inferred-type (take 2 (list 1 2 3))) :type))
         (println (get (inferred-type (interleave (list 1 2) (list 3 4))) :type))
         (println (get (inferred-type (drop-while even? (list 1 2 3))) :type))
         (println (get (inferred-type (take-nth 2 (list 1 2 3))) :type))
         (println (get (inferred-type (distinct (list 1 2 3))) :type))
         (println (get (inferred-type (filter even? (map inc (list 1 2 3)))) :type))
         (println (get (inferred-type (first (map inc (list 1 2 3)))) :type))
         (println (get (inferred-type (reduce + 0 (map inc (list 1 2 3)))) :type))",
        &[
            "List<Int>", "List<Int>", "List<Int>", "List<Int>", "List<Int>", "List<Int>", "List<Int>", "List<Int>",
            "Int", "Int",
        ],
    );
}

#[test]
fn v2_an_eager_pipeline_over_a_vector_keeps_its_element_type() {
    // §6 "The eager arm": a vector is read by index, so its pipeline is typed
    // too. Today these answer List<Any>, because the walk goes through a
    // VecSeq whose `first` is Any.
    prints(
        "(println (get (inferred-type (map inc [1 2 3])) :type))
         (println (get (inferred-type (filter even? [1 2 3])) :type))
         (println (get (inferred-type (take 2 [1 2 3])) :type))
         (println (get (inferred-type (filter even? (map inc [1 2 3]))) :type))
         (println (get (inferred-type (first (map inc [1 2 3]))) :type))
         (println (map inc [1 2 3]))
         (println (filter even? [1 2 3 4]))
         (println (take 2 [1 2 3]))
         (println (take 5 [1 2]))
         (println (map inc []))",
        &["List<Int>", "List<Int>", "List<Int>", "List<Int>", "Int", "(2 3 4)", "(2 4)", "(1 2)", "(1 2)", "()"],
    );
}

#[test]
fn guard_v2_an_error_in_an_eager_pipeline_surfaces_where_it_is_written() {
    // §5 and §9: "The eager arm traps where the pipeline is written, like any
    // other call." The lazy twin is in `lazy_views.rs`.
    let before = traps(
        "(def bad (map (fn [x] (first (rest (list x)))) (list 1 2)))
         (println :built)
         (println (first bad))",
        &["empty"],
    );
    assert!(!before.iter().any(|l| l == ":built"), "the map over a list must have run where it was written: {before:?}");
}

#[test]
fn v2_a_user_seq_type_takes_the_eager_arm_until_it_says_it_is_lazy() {
    // §5 "What is lazy": a type is lazy when it has a `lazy?` row answering
    // true. `Src` in `PROBE` has none, so `map` walks it at once; the same
    // type with the row (`LAZY_PROBE`) gets a view and is not touched.
    prints(
        &format!(
            "{PROBE}
             (def m (map inc (Src. 0 3)))
             (println (> @steps 0))
             (println (type m))
             (println m)
             (println (lazy? (Src. 0 3)))"
        ),
        &["true", ":List", "(1 2 3)", "false"],
    );
    prints(
        &format!(
            "{LAZY_PROBE}
             (def m (map inc (Src. 0 3)))
             (println @steps)
             (println (type m))
             (println (lazy? (Src. 0 3)))"
        ),
        &["0", ":Mapped", "true"],
    );
}

// ============================================================================
// 2. The typed collection is one call away (gate 23)
// ============================================================================

#[test]
fn v2_collecting_a_range_gives_a_typed_collection() {
    // §5: "(into [] (range n)) is a Vector<Int> and (doall (range n)) a
    // List<Int>." §6: the empty vector literal keys a clone as
    // Vector<Bottom>, so `into` types its result by what it adds.
    prints(
        "(println (get (inferred-type (into [] (range 5))) :type))
         (println (get (inferred-type (doall (range 5))) :type))
         (println (get (inferred-type (map inc (into [] (range 5)))) :type))
         (println (get (inferred-type (map inc (doall (range 5)))) :type))
         (println (get (inferred-type (into [] (list 1 2))) :type))
         (println (get (inferred-type (mapv inc (list 1 2))) :type))
         (println (into [] (range 5)))
         (println (doall (range 5)))
         (println (into [] (range 5 0 -2)))
         (println (count (into [] (range 100000))))",
        &[
            "Vector<Int>", "List<Int>", "List<Int>", "List<Int>", "Vector<Int>", "Vector<Int>", "[0 1 2 3 4]",
            "(0 1 2 3 4)", "[5 3 1]", "100000",
        ],
    );
}

#[test]
fn guard_v2_conj_never_changes_a_vector_someone_else_holds() {
    // Gate 23, last sentence. `conj` may append in place only to a vector
    // nobody else holds (§6); every other holder must see the vector it had:
    // a second local, a global, an element of another vector, a closure's
    // capture, an atom's content.
    prints(
        "(println (let [a [1] b (conj a 2)] (list a b)))
         (println (let [a [1] b (conj a 2) c (conj a 3)] (list a b c)))
         (def v [1 2])
         (def w (conj v 3))
         (println (list v w))
         (defn build [n@Int] (loop [i 0 acc []] (if (< i n) (recur (+ i 1) (conj acc i)) acc)))
         (def kept (build 3))
         (println (list (conj kept 9) kept (count (build 100000))))
         (println (let [inner [1] outer [inner]] (list (conj (nth outer 0) 2) outer)))
         (println (let [a [1] f (fn [] a)] (list (conj (f) 2) (f))))
         (println (let [a (atom [1])] (list (conj @a 2) @a)))
         (println (let [a [1 2]] (list (reduce conj a (list 3 4)) a)))",
        &[
            "([1] [1 2])",
            "([1] [1 2] [1 3])",
            "([1 2] [1 2 3])",
            "([0 1 2 9] [0 1 2] 100000)",
            "([1 2] [[1]])",
            "([1 2] [1])",
            "([1 2] [1])",
            "([1 2 3 4] [1 2])",
        ],
    );
}

// ============================================================================
// 3. Which arm (§5 "The rules C needs"; gate 24)
// ============================================================================

#[test]
fn v2_lazy_is_a_question_answered_by_the_type() {
    // §5 "What is lazy", §6 "Choosing the arm".
    prints(
        "(println (lazy? (range 3)))
         (println (lazy? (range)))
         (println (lazy? (iterate inc 0)))
         (println (lazy? (repeat 1)))
         (println (lazy? (cycle [1 2])))
         (println (lazy? (map inc (range 3))))
         (println (lazy? (seq (filter even? (range 3)))))
         (println (lazy? (cons 0 [1 2])))
         (println (lazy? (lazy [1 2])))
         (println (lazy? (list 1 2)))
         (println (lazy? [1 2]))
         (println (lazy? \"ab\"))
         (println (lazy? {:a 1}))
         (println (lazy? #{1}))
         (println (lazy? (seq [1 2])))
         (println (lazy? (seq \"ab\")))
         (println (lazy? (cons 0 (list 1))))
         (println (lazy? (map inc [1 2])))
         (println (lazy? 5))
         (println (get (inferred-type (lazy? (list 1))) :type))",
        &[
            "true", "true", "true", "true", "true", "true", "true", "true", "true", "false", "false", "false",
            "false", "false", "false", "false", "false", "false", "false", "Bool",
        ],
    );
}

#[test]
fn v2_laziness_spreads_in_the_documented_directions_and_no_other() {
    // Gate 24. Several collections: lazy when ANY is. `cons`: a list tail
    // stays a list, any other seq makes a (lazy) Cons.
    prints(
        "(println (take 3 (concat [1 2] (range))))
         (println (take 4 (interleave [1 2 3] (range))))
         (println (map2 + [1 2] (range)))
         (println (take 2 (map2 + (range) [1 2])))
         (println (take 4 (mapcat (fn [x] (range)) [1 2])))
         (println (list? (mapcat (fn [x] (range x)) [1 2])))
         (println (list? (mapcat (fn [x] (list x)) [1 2])))
         (println (type (map inc (cons 0 [1 2]))))
         (println (map inc (cons 0 [1 2])))
         (println (get (inferred-type (map inc (cons 0 (list 1 2)))) :type))
         (println (type (map inc (lazy-seq (list 1)))))
         (println (type (filter even? (map inc (range 3)))))
         (println (type (map inc (into [] (range 3)))))
         (println (type (map inc (doall (map inc (range 3))))))",
        &[
            "(1 2 0)", "(1 0 2 1)", "(1 3)", "(1 3)", "(0 1 2 3)", "false", "true", ":Mapped", "(1 2 3)",
            "List<Int>", ":Mapped", ":Filtered", ":List", ":List",
        ],
    );
}

#[test]
fn v2_lazy_opts_a_collection_in_and_is_the_identity_on_a_lazy_seq() {
    // §5: "(lazy coll) answers coll itself when it is already lazy, and a
    // Lazy record over (seq coll) otherwise."
    prints(
        &format!(
            "{PROBE}
             (println (type (lazy [1 2])))
             (println (type (lazy (list 1 2))))
             (println (type (lazy \"ab\")))
             (println (type (lazy (range 3))))
             (println (type (lazy (map inc (range 3)))))
             (println (type (lazy (lazy [1 2]))))
             (println (type (lazy (lazy-seq (list 1)))))
             (println (lazy [1 2 3]))
             (println (count (lazy [1 2 3])))
             (println (= (lazy [1 2 3]) (list 1 2 3)))
             (println (empty? (lazy [])))
             (println (reduce + 0 (lazy [1 2 3])))
             (println (into [] (lazy (list 1 2))))
             (println (count (lazy {{:a 1 :b 2}})))
             (println (type (map inc (lazy (Src. 0 3)))))
             (println @steps)
             (println (reduce + 0 (map inc (lazy (Src. 0 3)))))
             (println (probe))"
        ),
        &[
            ":Lazy", ":Lazy", ":Lazy", ":Range", ":Mapped", ":Lazy", ":LazySeq", "(1 2 3)", "3", "true", "true", "6",
            "[1 2]", "2", ":Mapped", "0", "6", "steps=0 reductions=1",
        ],
    );
}

#[test]
fn v2_lazy_buys_the_partial_pass() {
    // Gate 25: "(first (filter p (lazy v))) calls p up to the first match and
    // (first (filter p v)) calls it once per element."
    prints(
        &format!(
            "{COUNTERS}
             (def v [1 3 4 5 6 7])
             (println (first (filter ceven? (lazy v))))
             (println @pcalls)
             (reset! pcalls 0)
             (println (first (filter ceven? v)))
             (println @pcalls)
             (println (into [] (take 2 (map cinc (lazy v)))))
             (println @calls)
             (reset! calls 0)
             (println (into [] (take 2 (map cinc v))))
             (println @calls)"
        ),
        &["4", "3", "4", "6", "[2 4]", "2", "[2 4]", "6"],
    );
}

#[test]
fn v2_a_functions_laziness_follows_what_its_caller_passed() {
    // §5: "A library function that passes its argument through `map` answers
    // a list for a list and a view for a lazy seq." Also when the argument's
    // type is known only at runtime (`cs` is heterogeneous, so its elements
    // are Any and one compiled `pipe` serves both).
    prints(
        "(defn pipe [c] (map inc c))
         (println (type (pipe (list 1 2))))
         (println (type (pipe [1 2])))
         (println (type (pipe (range 2))))
         (println (type (pipe (lazy [1 2]))))
         (println (get (inferred-type (pipe (list 1 2))) :type))
         (println (get (inferred-type (pipe (range 2))) :type))
         (def cs [(list 1 2) (range 2) [5 6]])
         (println (type (pipe (nth cs 0))))
         (println (type (pipe (nth cs 1))))
         (println (type (pipe (nth cs 2))))
         (println (pipe (nth cs 0)))
         (println (pipe (nth cs 1)))
         (println (pipe (nth cs 2)))",
        &[
            ":List", ":List", ":Mapped", ":Mapped", "List<Int>", "Mapped", ":List", ":Mapped", ":List", "(2 3)",
            "(1 2)", "(6 7)",
        ],
    );
}

#[test]
fn guard_v2_the_bounded_sources_have_the_elements_they_had() {
    // `range` becomes a lazy source; every program that only looks at its
    // elements must not notice.
    prints(
        "(println (range 5))
         (println (count (range 5)))
         (println (reduce + 0 (range 5)))
         (println (map inc (range 3)))
         (println (filter even? (range 6)))
         (println (into [] (range 3)))
         (println (first (range 5)))
         (println (rest (range 3)))
         (println (reverse (range 3)))",
        &["(0 1 2 3 4)", "5", "10", "(1 2 3)", "(0 2 4)", "[0 1 2]", "0", "(1 2)", "(2 1 0)"],
    );
}
