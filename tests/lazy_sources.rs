//! Lazy sequences, phase V1 (`lazy-seqs.md` §6 "Sources are cursors", §12
//! "Sequence sources", gates 1–3): `range`, `iterate`, `repeat`, `cycle`
//! answer cursors with their own types.
//!
//! Tests named `guard_…` pass on the tree as it is and must keep passing.
//! Every other test fails until V1 lands. Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_sources

mod common;
use common::lazy::*;

// ---------------------------------------------------------------------------
// range
// ---------------------------------------------------------------------------

#[test]
fn v1_range_with_no_argument_is_the_naturals() {
    // Gate 1.
    prints(
        "(println (take 5 (range)))
         (println (first (range)))
         (println (first (rest (range))))
         (println (empty? (range)))
         (println (nth (range) 1000))
         (println (second (range)))",
        &["(0 1 2 3 4)", "0", "1", "false", "1000", "1"],
    );
}

#[test]
fn v1_range_takes_an_end_a_start_and_a_step() {
    // §12: (range n), (range a b), (range a b step). The prelude's
    // range-from / range-step spellings fold into these.
    prints(
        "(println (range 5))
         (println (range 2 5))
         (println (range 0 10 3))
         (println (range 5 0 -2))
         (println (range -2 2))
         (println (range 0 -3 -1))
         (println (into [] (range 3)))",
        &["(0 1 2 3 4)", "(2 3 4)", "(0 3 6 9)", "(5 3 1)", "(-2 -1 0 1)", "(0 -1 -2)", "[0 1 2]"],
    );
}

#[test]
fn v1_an_empty_range_is_an_empty_seq() {
    prints(
        "(println (range 0))
         (println (range 5 5))
         (println (range 5 2))
         (println (range 0 5 -1))
         (println (empty? (range 0)))
         (println (empty? (range 3 3)))
         (println (count (range 0)))
         (println (reduce + 100 (range 0)))
         (println (empty? (rest (rest (rest (range 3))))))",
        &["()", "()", "()", "()", "true", "true", "0", "100", "true"],
    );
}

#[test]
fn guard_v1_first_of_an_empty_range_traps() {
    // The Seq protocol is total: `first` traps on empty (§2).
    traps("(println (first (range 0)))", &["empty"]);
}

#[test]
fn v1_a_range_is_created_in_constant_time_and_counts_in_constant_time() {
    // §6: "(range n) is O(1) to create whatever n is". A billion elements is
    // only survivable if neither `range` nor `count` visits them.
    prints(
        "(def r (range 1000000000))
         (println (first r))
         (println (count r))
         (println (count (range 2 10 3)))
         (println (count (range 5 0 -2)))
         (println (count (range 10 0 -1)))
         (println (count (range 7 1000000000)))
         (println (count (rest r)))
         (println (nth r 999999))",
        &["0", "1000000000", "3", "3", "10", "999999993", "999999999", "999999"],
    );
}

#[test]
fn guard_v1_a_range_is_an_immutable_cursor() {
    // `rest` builds the next cursor; the one it was asked of is unchanged, and
    // two walks from the same cursor do not disturb each other.
    prints(
        "(def r (range 4))
         (def a (rest r))
         (def b (rest (rest r)))
         (println (first r))
         (println (first a))
         (println (first b))
         (println r)
         (println a)
         (println (reduce + 0 r))
         (println (reduce + 0 r))",
        &["0", "1", "2", "(0 1 2 3)", "(1 2 3)", "6", "6"],
    );
}

#[test]
fn v1_range_elements_are_ints_to_the_type_system() {
    // Gate 1: `(inferred-type (first (range)))` is Int. Sources keep their
    // element type (§10), which is what keeps a walk over one static.
    prints(
        "(println (get (inferred-type (first (range))) :type))
         (println (get (inferred-type (first (range 10))) :type))
         (println (get (inferred-type (first (rest (range 2 9)))) :type))
         (println (get (inferred-type (+ 1 (first (range)))) :type))",
        &["Int", "Int", "Int", "Int"],
    );
}

#[test]
fn v1_a_range_reduces_and_counts_at_five_million() {
    // Gate 2, and §3.5(c): today (count (range 200000)) overflows the stack.
    prints_within(
        "(println (count (range 200000)))
         (println (count (range 5000000)))
         (println (reduce + 0 (range 5000000)))
         (println (reduce + 0 (range 0 5000000 2)))
         (println (last (range 3000000)))",
        &["200000", "5000000", "12499997500000", "6249997500000", "2999999"],
        LONG_TIMEOUT,
    );
}

#[test]
fn v1_reducing_a_range_takes_constant_memory() {
    // Gate 2: max RSS flat between 1M and 5M elements.
    let prog = |n: u64| format!("(println (reduce + 0 (range {n})))");
    let small = max_rss_bytes(&prog(1_000_000), LONG_TIMEOUT);
    let large = max_rss_bytes(&prog(5_000_000), LONG_TIMEOUT);
    assert!(
        (large as f64) < (small as f64) * 1.25,
        "reducing a range retains memory: {small} bytes at 1M, {large} at 5M"
    );
}

#[test]
fn v1_first_match_in_a_billion_element_range_returns_at_once() {
    // Gate 3. `filter` arrives in V2; a hand-written search over the cursor is
    // the V1 half: only possible if (range 2 1000000000) builds nothing.
    prints(
        "(defn prime? [n@Int] (loop [d 2] (if (> (* d d) n) true (if (= 0 (rem n d)) false (recur (+ d 1))))))
         (defn find-first [p s] (if (empty? s) nil (if (p (first s)) (first s) (recur p (rest s)))))
         (println (find-first prime? (range 2 1000000000)))
         (println (find-first (fn [x] (> x 1000)) (range 2 1000000000)))
         (println (find-first (fn [x] (and (prime? x) (> x 100000))) (range 2 1000000000)))",
        &["2", "1001", "100003"],
    );
}

// ---------------------------------------------------------------------------
// iterate, repeat, cycle
// ---------------------------------------------------------------------------

#[test]
fn v1_iterate_is_an_infinite_cursor() {
    // Gate 1, and §12's arity change: Clojure's (iterate f x).
    prints(
        "(println (take 3 (iterate inc 0)))
         (println (take 5 (iterate (fn [x] (* 2 x)) 1)))
         (println (first (iterate inc 7)))
         (println (empty? (iterate inc 0)))
         (println (nth (iterate (fn [x] (+ x 3)) 0) 10))
         (println (take 3 (iterate (fn [v] (conj v 0)) [])))",
        &["(0 1 2)", "(1 2 4 8 16)", "7", "false", "30", "([] [0] [0 0])"],
    );
}

#[test]
fn v1_iterate_calls_its_function_only_to_step() {
    // §6: `first` is the stored value; `rest` applies f once. Creating the
    // cursor and reading its head call nothing.
    prints(
        &format!(
            "{COUNTERS}
             (def it (iterate cinc 0))
             (println @calls)
             (println (first it))
             (println @calls)
             (println (first (rest it)))
             (println @calls)
             (println (nth it 10))
             (println @calls)"
        ),
        &["0", "0", "0", "1", "1", "10", "11"],
    );
}

#[test]
fn v1_repeat_is_infinite_and_repeat_n_is_bounded() {
    // §12 "Arity collisions": until multi-arity defn lands, the bounded forms
    // ship as repeat-n / repeatedly-n and the bare names are Clojure's
    // one-argument arities.
    prints(
        "(println (take 2 (repeat :x)))
         (println (first (repeat 7)))
         (println (empty? (repeat 7)))
         (println (nth (repeat :y) 100000))
         (println (repeat-n 3 :x))
         (println (count (repeat-n 3 :x)))
         (println (repeat-n 0 :x))
         (println (empty? (repeat-n 0 :x)))
         (println (reduce + 0 (repeat-n 4 5)))",
        &["(:x :x)", "7", "false", ":y", "(:x :x :x)", "3", "()", "true", "20"],
    );
}

#[test]
fn v1_cycle_repeats_a_collection_forever() {
    // Gate 1. §12: an empty collection cycles to the empty seq.
    prints(
        "(println (take 5 (cycle [1 2])))
         (println (take 3 (cycle (list 7))))
         (println (take 7 (cycle (range 3))))
         (println (nth (cycle [:a :b :c]) 100))
         (println (empty? (cycle [1])))
         (println (cycle []))
         (println (empty? (cycle [])))
         (println (empty? (cycle (list))))
         (println (count (cycle [])))",
        &["(1 2 1 2 1)", "(7 7 7)", "(0 1 2 0 1 2 0)", ":b", "false", "()", "true", "true", "0"],
    );
}

#[test]
fn v1_the_bounded_iterate_and_cycle_are_removed() {
    // §12: "(iterate n f x) and (cycle n coll) … are removed, not overloaded".
    // `(take n …)` is the spelling. A leftover three-argument call is an error,
    // not a silent reinterpretation of its arguments.
    traps("(println (iterate 3 inc 0))", &[]);
    traps("(println (cycle 3 [1 2]))", &[]);
}

// ---------------------------------------------------------------------------
// The rows every source has: Seq, Reducible, Counted, Show, Eq
// ---------------------------------------------------------------------------

#[test]
fn v1_sources_print_as_their_elements() {
    // Show rows. `str` and nesting inside a collection go through the same row.
    prints(
        "(println (range 3))
         (println (str (range 3)))
         (println (str \"r=\" (range 2 4)))
         (println [(range 2) (repeat-n 2 :a)])
         (println (rest (range 3)))
         (println (repeat-n 2 [1]))",
        &["(0 1 2)", "(0 1 2)", "r=(2 3)", "[(0 1) (:a :a)]", "(1 2)", "([1] [1])"],
    );
}

#[test]
fn v1_sources_are_equal_to_sequences_with_their_elements() {
    // Eq rows, and P3's rule: stepping stops at the first difference, so a
    // finite seq against an infinite one answers.
    prints(
        "(println (= (range 3) (list 0 1 2)))
         (println (= [0 1 2] (range 3)))
         (println (= (range 3) (range 3)))
         (println (= (range 3) (range 0 3 1)))
         (println (= (range 3) (range 4)))
         (println (= (range 0) (list)))
         (println (= (repeat-n 2 :x) [:x :x]))
         (println (= (take 3 (cycle [1 2])) (list 1 2 1)))
         (println (= (list 0 1 2) (range)))
         (println (= (range) (list 0 1 2)))
         (println (= (range) [0 1 5]))
         (println (!= (range 3) [0 1 2]))",
        &["true", "true", "true", "true", "false", "true", "true", "true", "false", "false", "false", "false"],
    );
}

#[test]
fn v1_sources_are_not_lists() {
    // The names are the proposal's (§6 table, §12, phase V1). One test pins
    // them, so a rename shows up here and nowhere else.
    prints(
        "(println (type (range 3)))
         (println (type (range)))
         (println (type (iterate inc 0)))
         (println (type (repeat 1)))
         (println (type (cycle [1 2])))
         (println (list? (range 3)))
         (println (vector? (range 3)))",
        &[":Range", ":Naturals", ":Iterate", ":Repeat", ":Cycle", "false", "false"],
    );
}

#[test]
fn v1_every_consumer_already_accepts_a_source() {
    // §6: "Every consumer in the prelude already begins with (seq coll)".
    prints(
        "(println (reduce + 0 (range 5)))
         (println (reduce (fn [acc x] (conj acc x)) [] (range 3)))
         (println (into [] (repeat-n 2 0)))
         (println (mapv inc (range 3)))
         (println (filterv even? (range 6)))
         (println (last (range 5)))
         (println (second (range 5)))
         (println (nth (range 5) 3))
         (println (nth (range 5) 9 :none))
         (println (some (fn [x] (> x 3)) (range 5)))
         (println (every? (fn [x] (< x 5)) (range 5)))
         (println (get (frequencies (take 5 (cycle [:a :b]))) :a))
         (println (sort (range 3 0 -1)))
         (println (reverse (range 3)))
         (println (type (reverse (range 3))))",
        &[
            "10", "[0 1 2]", "[0 0]", "[1 2 3]", "[0 2 4]", "4", "1", "3", ":none", "true", "true",
            "3", "(1 2 3)", "(2 1 0)", ":List",
        ],
    );
}

#[test]
fn guard_v1_nth_past_the_end_of_a_range_traps() {
    traps("(println (nth (range 3) 5))", &[]);
}

#[test]
fn guard_v1_dotimes_still_counts_from_zero() {
    // `dotimes` is `(run! f (range n))`; it rides on the new Range.
    prints("(dotimes [i 3] (println i))", &["0", "1", "2"]);
}
