//! Lazy sequences, phase V4 (`lazy-seqs.md` §6 "Early termination: reduced",
//! gate 12): `reduced`, `reduced?`, `unreduced`; every `Reducible` loop checks
//! for it; `take`, `take-while`, `some`, `every?` and `nth` fuse.
//!
//! Every test here fails until V4 lands. Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_reduced

mod common;
use common::lazy::*;

/// Sum until an element above 3 arrives; sum until the sum reaches 3.
const RFS: &str = "
(defn upto3 [a x] (if (> x 3) (reduced a) (+ a x)))
(defn until3 [a x] (if (>= a 3) (reduced a) (+ a x)))
(defn first2 [a x] (if (>= a 2) (reduced a) (+ a 1)))
";

#[test]
fn v4_reduced_is_a_wrapper_with_a_predicate_and_an_unwrapper() {
    prints(
        "(println (reduced? (reduced 1)))
         (println (reduced? 1))
         (println (reduced? nil))
         (println (reduced? (list 1)))
         (println (unreduced (reduced 5)))
         (println (unreduced 5))
         (println (unreduced (reduced nil)))
         (println (unreduced (reduced (list 1 2))))
         (println (type (reduced 1)))",
        &["true", "false", "false", "false", "5", "5", "nil", "(1 2)", ":Reduced"],
    );
}

#[test]
fn v4_gate_12_reduce_over_an_infinite_range_stops_at_reduced() {
    prints(
        "(println (reduce (fn [a x] (if (> x 3) (reduced a) (+ a x))) 0 (range)))",
        &["6"],
    );
}

#[test]
fn v4_every_reducible_loop_stops_at_reduced() {
    // "every reduce loop checks for it": one line per kind of thing that can
    // be reduced. An unchecked loop either never returns (the infinite
    // sources) or hands back a Reduced record instead of a number.
    let cases: &[(&str, &str)] = &[
        ("(reduce upto3 0 (list 1 2 3 4 5 6))", "6"),
        ("(reduce upto3 0 (rest (list 0 1 2 3 4 5 6)))", "6"),
        ("(reduce upto3 0 [1 2 3 4 5 6])", "6"),
        ("(reduce upto3 0 (seq [1 2 3 4 5 6]))", "6"),
        ("(reduce upto3 0 (rest [0 1 2 3 4 5 6]))", "6"),
        ("(reduce upto3 0 (range 10))", "6"),
        ("(reduce upto3 0 (range 1 10 2))", "4"),
        ("(reduce upto3 0 (range))", "6"),
        ("(reduce upto3 0 (rest (range)))", "6"),
        ("(reduce upto3 0 (iterate inc 0))", "6"),
        ("(reduce until3 0 (repeat 1))", "3"),
        ("(reduce until3 0 (repeat-n 100 1))", "3"),
        ("(reduce until3 0 (cycle [1 2]))", "3"),
        ("(reduce first2 0 \"abcdef\")", "2"),
        ("(reduce first2 0 {:a 1 :b 2 :c 3})", "2"),
        ("(reduce first2 0 #{1 2 3})", "2"),
        ("(reduce upto3 0 (cons 1 (seq [2 3 4 5 6])))", "6"),
        ("(reduce upto3 0 (map inc (range)))", "6"),
        ("(reduce upto3 0 (filter odd? (range)))", "4"),
        ("(reduce upto3 0 (remove odd? (range)))", "2"),
        ("(reduce upto3 0 (keep (fn [x] (if (odd? x) x nil)) (range)))", "4"),
        ("(reduce upto3 0 (map-indexed (fn [i x] (+ i x)) (range)))", "2"),
        ("(reduce upto3 0 (mapcat (fn [x] (list x x)) (range)))", "12"),
        ("(reduce upto3 0 (concat [1 2] (range 3 100)))", "6"),
        ("(reduce upto3 0 (concat (list) (range)))", "6"),
        ("(reduce upto3 0 (drop 1 (range)))", "6"),
        ("(reduce upto3 0 (drop-while (fn [x] (< x 2)) (range)))", "5"),
        ("(reduce upto3 0 (take-nth 2 (range)))", "2"),
        ("(reduce upto3 0 (interpose 0 (range)))", "6"),
        ("(reduce upto3 0 (interleave (range) (range)))", "12"),
        ("(reduce upto3 0 (distinct (cycle [1 2 3 4])))", "6"),
        ("(reduce upto3 0 (dedupe (mapcat (fn [x] (list x x)) (range))))", "6"),
        ("(reduce upto3 0 (map2 + (range) (range)))", "2"),
        ("(reduce upto3 0 (seq (map inc (range))))", "6"),
        ("(reduce upto3 0 (rest (filter odd? (range))))", "3"),
        ("(reduce (fn [a p] (if (> (count a) 1) (reduced a) (conj a (first p)))) [] (partition 2 (range)))", "[0 2]"),
    ];
    let mut prog = String::from(RFS);
    for (form, _) in cases {
        prog.push_str(&format!("(println {form})\n"));
    }
    let out = Run { timeout: LONG_TIMEOUT, ..Run::new(&prog) }.go();
    let lines = out.lines().unwrap_or_else(|| panic!("a reduce did not stop: {}", out.describe()));
    let wrong: Vec<String> = cases
        .iter()
        .zip(&lines)
        .filter(|((_, want), got)| got.as_str() != *want)
        .map(|((form, want), got)| format!("{form} is {got}, expected {want}"))
        .collect();
    assert!(wrong.is_empty() && lines.len() == cases.len(), "{}\n{}", wrong.join("\n"), out.describe());
}

#[test]
fn v4_the_reducing_function_is_not_called_after_it_answers_reduced() {
    prints(
        "(def n (atom 0))
         (defn rf [a x] (swap! n inc) (if (> x 3) (reduced a) (+ a x)))
         (println (reduce rf 0 (range)))
         (println @n)
         (reset! n 0)
         (println (reduce rf 0 (map inc (list 1 2 3 4 5 6 7 8))))
         (println @n)
         (reset! n 0)
         (println (reduce rf 0 [9 1 2]))
         (println @n)",
        &["6", "5", "5", "3", "0", "1"],
    );
}

#[test]
fn v4_reduce_answers_the_value_inside_never_the_wrapper() {
    prints(
        "(println (reduced? (reduce (fn [a x] (reduced a)) 0 (range))))
         (println (+ 1 (reduce (fn [a x] (reduced 41)) 0 (range))))
         (println (reduce (fn [a x] (reduced :stop)) 0 (range)))
         (println (reduce (fn [a x] (reduced nil)) 0 (list 1 2)))
         (println (reduce (fn [a x] (reduced :stop)) 0 (list)))
         (println (reduce (fn [a x] (reduced :stop)) 0 (map inc (list))))
         (println (reduce (fn [a x] (reduced [a x])) :init (filter even? (map inc (range)))))",
        &["false", "42", ":stop", "nil", "0", "0", "[:init 2]"],
    );
}

#[test]
fn v4_an_inner_reduction_stopping_does_not_stop_the_outer_one() {
    // The reduced marker must be consumed by the loop it was aimed at, also
    // when both loops are layers of one fused pipeline.
    prints(
        "(println (reduce (fn [a x] (+ a (reduce (fn [b y] (if (> y 1) (reduced b) (+ b y))) 0 (range)))) 0 (list 1 2 3)))
         (println (reduce + 0 (mapcat (fn [x] (take 2 (range))) (list 1 2 3))))
         (println (reduce + 0 (map (fn [x] (reduce + 0 (take x (range)))) (range 5))))
         (println (into [] (mapcat (fn [x] (take-while (fn [y] (< y x)) (range))) (range 4))))
         (println (reduce + 0 (take 3 (mapcat (fn [x] (take 2 (repeat x))) (range)))))",
        &["3", "3", "10", "[0 0 1 0 1 2]", "1"],
    );
}

#[test]
fn v4_early_terminating_consumers_fuse() {
    // V4's exit: "fused take, take-while, some, every?, nth". Fused means the
    // source's loop runs (reductions=1), its cursor is never stepped
    // (steps=0), and the loop stops at the element that decides the answer
    // (items) although the source has a billion.
    let cases: &[(&str, &str, &str)] = &[
        ("(reduce + 0 (take 5 (map inc (Src. 0 1000000000))))", "15", "steps=0 reductions=1 items=5"),
        ("(reduce + 0 (take 2 (take 5 (Src. 0 1000000000))))", "1", "steps=0 reductions=1 items=2"),
        ("(into [] (take 3 (filter even? (Src. 0 1000000000))))", "[0 2 4]", "steps=0 reductions=1 items=5"),
        ("(count (take 5 (filter even? (Src. 0 1000000000))))", "5", "steps=0 reductions=1 items=9"),
        ("(reduce + 0 (take-while (fn [x] (< x 4)) (Src. 0 1000000000)))", "6", "steps=0 reductions=1 items=5"),
        ("(some (fn [x] (> x 10)) (map inc (Src. 0 1000000000)))", "true", "steps=0 reductions=1 items=11"),
        ("(every? (fn [x] (< x 5)) (Src. 0 1000000000))", "false", "steps=0 reductions=1 items=6"),
        ("(nth (map inc (Src. 0 1000000000)) 7)", "8", "steps=0 reductions=1 items=8"),
        (
            "(reduce (fn [a x] (if (> x 6) (reduced a) (+ a x))) 0 (map inc (filter even? (Src. 0 1000000000))))",
            "9",
            "steps=0 reductions=1 items=7",
        ),
        ("(mapv inc (take 2 (Src. 0 1000000000)))", "[1 2]", "steps=0 reductions=1 items=2"),
        ("(doall (take 2 (map inc (Src. 0 1000000000))))", "(1 2)", "steps=0 reductions=1 items=2"),
    ];
    let mut prog = String::from(PROBE_REDUCED);
    for (expr, _, _) in cases {
        prog.push_str(&format!("(probe-reset) (println {expr}) (println (probe))\n"));
    }
    let out = Run { timeout: LONG_TIMEOUT, ..Run::new(&prog) }.go();
    let lines = out.lines().unwrap_or_else(|| panic!("program did not run to its end: {}", out.describe()));
    assert_eq!(lines.len(), cases.len() * 2, "{}", out.describe());
    let mut wrong = Vec::new();
    for (i, (expr, value, probe)) in cases.iter().enumerate() {
        if &lines[2 * i] != value {
            wrong.push(format!("{expr}\n    answered {}, expected {value}", lines[2 * i]));
        }
        if &lines[2 * i + 1] != probe {
            wrong.push(format!("{expr}\n    consumed its source with {}, expected {probe}", lines[2 * i + 1]));
        }
    }
    assert!(wrong.is_empty(), "not fused, or did not stop:\n{}", wrong.join("\n"));
}

#[test]
fn guard_v4_reducing_a_typed_collection_still_infers_its_number() {
    // Gate 12, last clause, and §6: a `Reduced` box in the accumulator must
    // not turn the accumulator of an ordinary reduce into a union. These
    // answer `Int` and `Float` today and must after V4.
    prints(
        "(println (get (inferred-type (reduce + 0 (list 1 2 3))) :type))
         (println (get (inferred-type (reduce + 0 [1 2 3])) :type))
         (println (get (inferred-type (reduce + 0.0 (list 1.5 2.5))) :type))
         (println (get (inferred-type (reduce (fn [a x] (+ a (* x x))) 0 [1 2 3])) :type))",
        &["Int", "Int", "Float", "Int"],
    );
}

#[test]
fn v4_taking_nothing_does_not_touch_the_source() {
    prints(
        &format!(
            "{PROBE_REDUCED}
             (println (reduce + 0 (take 0 (Src. 0 1000000000))))
             (println (into [] (take 0 (map inc (Src. 0 1000000000)))))
             (println @items)
             (println @steps)"
        ),
        &["0", "[]", "0", "0"],
    );
}

#[test]
fn v4_reducing_a_take_of_an_infinite_source_terminates() {
    // The source's own loop (range-loop and its relatives) must check too.
    prints(
        "(println (reduce + 0 (take 5 (range))))
         (println (count (take 5 (iterate inc 0))))
         (println (into [] (take 3 (cycle [1 2]))))
         (println (reduce + 0 (take 3 (repeat 2))))
         (println (into [] (take-while (fn [x] (< x 3)) (range))))
         (println (mapv inc (take 2 (range))))
         (println (filterv even? (take 5 (range))))
         (println (get (frequencies (take 6 (cycle [:a :b :c]))) :a))
         (println (doall (take 3 (map inc (range)))))
         (println (reduce + 0 (take 5 (map inc (range)))))",
        &["10", "5", "[1 2 1]", "6", "[0 1 2]", "[1 2]", "[0 2 4]", "2", "(1 2 3)", "15"],
    );
}

#[test]
fn v4_a_fused_take_computes_exactly_the_elements_it_yields() {
    // The reduce-path twin of v2_take_computes_exactly_the_elements_it_yields.
    prints(
        &format!(
            "{COUNTERS}
             (println (reduce + 0 (take 2 (map cinc (lazy (list 1 2 3 4))))))
             (println @calls)
             (println (into [] (take 1 (filter ceven? (lazy (list 1 2 3 4 6))))))
             (println @pcalls)
             (reset! calls 0)
             (println (into [] (take 3 (map cinc (range)))))
             (println @calls)"
        ),
        &["5", "2", "[2]", "2", "[1 2 3]", "3"],
    );
}
