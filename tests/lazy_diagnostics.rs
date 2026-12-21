//! Lazy sequences, phase V3 (`lazy-seqs.md` §10 "What the compiler should
//! say", gate 11): where the choice of arm costs something, the compiler says
//! so. The eager arm's hazard is a partial consumer over a whole pass; a
//! view's are being discarded and being traversed twice.
//!
//! `xs` below is `(range 3)`: the list `(0 1 2)` on the tree as it is, and
//! a lazy source after V1, so a pipeline over it is a view. The same shapes
//! over a list are not views and must stay silent; each section has that
//! control.
//!
//! Each diagnostic has a control that must stay SILENT, because a lint that
//! fires on the idiom it recommends is worse than none.
//!
//! The proposal gives each message "in substance", so a test matches a few
//! words of it on one stderr line that starts `warning:` or `hint:`, and the
//! name the message must point at. The level is checked by its own test.
//!
//! Every test here fails until V3 lands, except those named `guard_…`.
//! Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_diagnostics

mod common;
use common::lazy::*;

const F: &str = "(defn f [x] (+ x 1)) (def xs (range 3))";

/// Several programs that must all be silent, run as ONE process (each child
/// pays a prelude load). A diagnostic names what it is about, so the failure
/// still says which case spoke.
#[track_caller]
fn silent_all(cases: &[String]) {
    silent(&cases.join("\n"));
}

// ---------------------------------------------------------------------------
// 1. A view whose result is discarded (Rust's must_use)
// ---------------------------------------------------------------------------

#[test]
fn v3_a_discarded_view_in_a_do_warns() {
    // "this `map` is lazy and its result is not used, so `f` never runs.
    //  Use `doseq` or `run!` for effects."
    let out = diagnoses(&format!("{F} (println (do (map f xs) 5))"), &["map", "lazy", "not used"]);
    assert!(
        out.diagnostics().iter().any(|d| d.contains("doseq") || d.contains("run!")),
        "the warning should name doseq or run!: {:?}",
        out.diagnostics()
    );
}

#[test]
fn v3_a_discarded_view_warns_in_every_statement_position() {
    // "a non-final form of a `do`, `let` or function body, or a discarded
    //  top-level form inside `do`".
    diagnoses(&format!("{F} (println (let [a 1] (map f xs) a))"), &["map", "lazy", "not used"]);
    diagnoses(&format!("{F} (defn g [ys] (map f ys) 5) (println (g xs))"), &["map", "lazy", "not used"]);
    diagnoses(&format!("{F} (println ((fn [ys] (filter even? ys) 5) xs))"), &["filter", "lazy", "not used"]);
    diagnoses(&format!("{F} (do (map f xs) (println 5))"), &["map", "lazy", "not used"]);
}

#[test]
fn v3_a_discarded_view_warns_whatever_built_it() {
    diagnoses(&format!("{F} (println (do (filter even? xs) 5))"), &["filter", "lazy", "not used"]);
    diagnoses(&format!("{F} (println (do (concat xs xs) 5))"), &["concat", "lazy", "not used"]);
    diagnoses(&format!("{F} (println (do (take 2 (map f xs)) 5))"), &["lazy", "not used"]);
    diagnoses(&format!("{F} (println (do (mapcat (fn [x] (list x)) xs) 5))"), &["mapcat", "lazy", "not used"]);
    diagnoses(&format!("{F} (println (do (for [x xs] (f x)) 5))"), &["lazy", "not used"]);
}

#[test]
fn v3_the_classic_map_println_mistake_warns_and_prints_nothing() {
    // §5: "(map println (range 3)), result discarded … prints nothing; the
    // compiler warns".
    let out = diagnoses("(def xs (range 3)) (do (map println xs) nil)", &["map", "lazy", "not used"]);
    assert_eq!(out.lines().unwrap(), Vec::<String>::new(), "the discarded map must not have printed");
}

#[test]
fn guard_v3_map_println_over_a_list_prints_and_says_nothing() {
    // §5: over a list or vector the same form runs at once. It is dead code
    // with an effect, not a view that never runs.
    let src = "(def ys (list 1 2 3)) (do (map println ys) nil)";
    silent(src);
    check_lines(src, &run(src), &["1", "2", "3"]);
}

#[test]
fn guard_v3_consuming_for_effect_is_silent() {
    // The controls of gate 11: the spellings the warning recommends.
    silent_all(&[
        format!("{F} (println (do (doseq [x xs] (f x)) 5))"),
        format!("{F} (println (do (run! f xs) 5))"),
        format!("{F} (println (do (dorun (map f xs)) 5))"),
        format!("{F} (println (do (count (map f xs)) 5))"),
        format!("{F} (println (do (reduce + 0 (map f xs)) 5))"),
    ]);
}

#[test]
fn guard_v3_a_view_in_result_position_is_silent() {
    silent_all(&[
        format!("{F} (println (do 5 (map f xs)))"),
        format!("{F} (defn g [ys] (map f ys)) (println (g xs))"),
        format!("{F} (println (let [s (map f xs)] (reduce + 0 s)))"),
        format!("{F} (println (reduce + 0 (filter even? (map f xs))))"),
        format!("{F} (println (into [] (take 2 (map f xs))))"),
    ]);
}

#[test]
fn guard_v3_a_discarded_list_is_silent() {
    // Only a VIEW is lazy. A realized collection discarded is ordinary dead
    // code, and so is the result of a sequence function over a list or vector.
    silent_all(&[
        format!("{F} (println (do (list 1 2) 5))"),
        format!("{F} (println (do (into [] xs) 5))"),
        format!("{F} (println (do (map f (list 1 2)) 5))"),
        format!("{F} (println (do (filter even? [1 2]) 5))"),
        format!("{F} (println (let [a 1] (concat (list 1) [2]) a))"),
    ]);
}

// ---------------------------------------------------------------------------
// 2. A view traversed twice (C#'s CA1851)
// ---------------------------------------------------------------------------

#[test]
fn v3_a_local_view_consumed_twice_warns_and_names_it() {
    // "`s` is a lazy view and is traversed twice here; `f` runs twice per
    //  element. Bind `(doall …)` to compute once, or `(lazy-seq …)` to
    //  compute once lazily."
    let out = diagnoses(
        &format!("{F} (defn g [ys] (let [s (map f ys)] (+ (count s) (reduce + 0 s)))) (println (g xs))"),
        &["`s`", "traversed twice"],
    );
    let diags = out.diagnostics().join("\n");
    assert!(diags.contains("doall"), "the warning should name doall: {diags}");
    assert!(diags.contains("lazy-seq"), "the warning should name lazy-seq: {diags}");
    assert_eq!(out.lines().unwrap(), vec!["9"]);
}

#[test]
fn v3_twice_traversed_warns_at_top_level_and_through_any_two_consumers() {
    diagnoses(&format!("{F} (println (let [s (filter even? xs)] (list (into [] s) (into [] s))))"), &["`s`", "traversed twice"]);
    diagnoses(&format!("{F} (println (let [pipeline (map f xs)] (if (empty? pipeline) 0 (first pipeline))))"), &["`pipeline`", "traversed twice"]);
    diagnoses(&format!("{F} (println (let [s (map f xs)] (println s) (count s)))"), &["`s`", "traversed twice"]);
}

#[test]
fn guard_v3_a_view_consumed_once_is_silent() {
    silent_all(&[
        format!("{F} (defn g [ys] (let [s (map f ys)] (reduce + 0 s))) (println (g xs))"),
        format!("{F} (defn g [ys] (let [s (map f ys) t (filter even? s)] (reduce + 0 t))) (println (g xs))"),
    ]);
}

#[test]
fn v3_a_realized_or_memoized_local_consumed_twice_is_silent() {
    // The two fixes the warning recommends, a plain list, and a pipeline
    // over a list, whose result is a list.
    silent_all(&[
        format!("{F} (println (let [s (map f (list 1 2 3))] (+ (count s) (reduce + 0 s))))"),
        format!("{F} (defn g [ys] (let [s (map f ys)] (+ (count s) (reduce + 0 s)))) (println (g [1 2 3]))"),
        format!("{F} (defn g [ys] (let [s (doall (map f ys))] (+ (count s) (reduce + 0 s)))) (println (g xs))"),
        format!("{F} (defn g [ys] (let [s (into [] (map f ys))] (+ (count s) (reduce + 0 s)))) (println (g xs))"),
        format!("{F} (defn g [ys] (let [s (lazy-seq (map f ys))] (+ (count s) (reduce + 0 s)))) (println (g xs))"),
        format!("{F} (defn g [ys] (+ (count ys) (reduce + 0 ys))) (println (g xs))"),
    ]);
}

// ---------------------------------------------------------------------------
// 3. (def name <view>)
// ---------------------------------------------------------------------------

#[test]
fn v3_def_of_a_view_hints_that_every_use_recomputes() {
    // "`name` is a lazy view: every use recomputes it.
    //  `(def name (doall …))` to compute once."
    let out = diagnoses(&format!("{F} (def parsed (map f xs)) (println (count parsed))"), &["`parsed`", "lazy view", "recomputes"]);
    assert!(out.diagnostics().join("\n").contains("doall"), "{:?}", out.diagnostics());
    diagnoses(&format!("{F} (def evens (filter even? (lazy [1 2 3 4]))) (println (count evens))"), &["`evens`", "recomputes"]);
}

#[test]
fn v3_def_of_a_view_over_an_infinite_source_is_silent() {
    // "Not shown when the source is statically infinite
    //  ((range), iterate, repeat, cycle)": such a def cannot be realized.
    silent_all(&[
        format!("{F} (def nat (map f (range))) (println (first nat))"),
        "(def evens (filter even? (range))) (println (first evens))".to_string(),
        "(def pows (map (fn [x] (* x x)) (iterate inc 1))) (println (first pows))".to_string(),
        "(def ones (map inc (repeat 0))) (println (first ones))".to_string(),
        "(def rr (map inc (cycle [1 2]))) (println (first rr))".to_string(),
    ]);
}

#[test]
fn v3_def_of_a_realized_sequence_is_silent() {
    // Gate 11's control: (def xs (doall …)).
    silent_all(&[
        format!("{F} (def parsed (doall (map f xs))) (println (count parsed))"),
        format!("{F} (def parsed (into [] (map f xs))) (println (count parsed))"),
        format!("{F} (def parsed (mapv f xs)) (println (count parsed))"),
        format!("{F} (def parsed (lazy-seq (map f xs))) (println (count parsed))"),
        format!("{F} (def total (reduce + 0 (map f xs))) (println total)"),
        // Over a list the result is a list; a source is not a view.
        format!("{F} (def parsed (map f (list 1 2 3))) (println (count parsed))"),
        "(def r (range 10)) (println (count r))".to_string(),
        "(def lv (lazy [1 2 3])) (println (count lv))".to_string(),
    ]);
}

// ---------------------------------------------------------------------------
// 4. (doall s) in statement position
// ---------------------------------------------------------------------------

#[test]
fn v3_doall_for_effect_on_a_view_warns_that_the_view_is_still_a_view() {
    // "`doall` returns the realized list; `s` itself is still a view."
    // §5: the Clojure habit that silently stops working.
    diagnoses(
        &format!("{F} (defn g [ys] (let [s (map f ys)] (doall s) (first s))) (println (g xs))"),
        &["doall", "still a view"],
    );
}

#[test]
fn guard_v3_doall_whose_result_is_bound_is_silent() {
    silent_all(&[
        format!("{F} (defn g [ys] (let [s (doall (map f ys))] (first s))) (println (g xs))"),
        format!("{F} (defn g [ys] (doall (map f ys))) (println (g xs))"),
    ]);
}

// ---------------------------------------------------------------------------
// 5. A view in condition position
// ---------------------------------------------------------------------------

#[test]
fn guard_v3_a_view_as_a_condition_warns_that_it_is_always_true() {
    // "always true; did you mean (not (empty? …))?": the existing
    // collection-condition warning, extended to every lazy seq.
    // Written inline: each is a list on the tree as it is and a lazy seq
    // after V1, and must warn as both.
    diagnoses(&format!("{F} (println (if (filter even? (range 3)) :some :none))"), &["always", "empty?"]);
    diagnoses(&format!("{F} (println (if (map f (list)) :some :none))"), &["always", "empty?"]);
    diagnoses(&format!("{F} (println (when (take 2 (range 3)) :some))"), &["always", "empty?"]);
    diagnoses("(println (if (range 0) :some :none))", &["always", "empty?"]);
}

#[test]
fn guard_v3_asking_whether_a_view_is_empty_is_silent() {
    silent_all(&[
        format!("{F} (println (if (empty? (filter even? xs)) :none :some))"),
        format!("{F} (println (if (not (empty? (map f xs))) :some :none))"),
    ]);
}

#[test]
fn guard_v3_a_list_as_a_condition_still_warns() {
    diagnoses("(println (if (list 1) 1 2))", &["always truthy", "empty?"]);
}

// ---------------------------------------------------------------------------
// 6. A cursor walk over a view
// ---------------------------------------------------------------------------

#[test]
fn v3_stepping_a_view_in_a_loop_hints_at_the_dispatch_cost() {
    // "stepping a view costs a runtime dispatch per layer; `reduce`, or
    //  `(doall …)` first, avoids it."
    let out = diagnoses(
        &format!(
            "{F} {WALK}
             (println (walk-sum (map f xs) 0))"
        ),
        &["dispatch", "layer"],
    );
    let diags = out.diagnostics().join("\n");
    assert!(diags.contains("reduce") && diags.contains("doall"), "the hint should name reduce and doall: {diags}");
    diagnoses(
        &format!("{F} (println (loop [s (filter even? xs) n 0] (if (empty? s) n (recur (rest s) (+ n (first s))))))"),
        &["dispatch", "layer"],
    );
}

#[test]
fn guard_v3_stepping_a_list_or_reducing_a_view_is_silent() {
    silent_all(&[
        format!("{F} {WALK} (println (walk-sum xs 0))"),
        format!("{F} {WALK} (println (walk-sum (doall (map f xs)) 0))"),
        format!("{F} (println (reduce + 0 (map f xs)))"),
        format!("{F} (println (first (map f xs)))"),
    ]);
}

// ---------------------------------------------------------------------------
// 7. Arithmetic on a lazy-seq body's captures
// ---------------------------------------------------------------------------

#[test]
fn v3_arithmetic_on_a_lazy_seq_capture_hints_at_the_annotation() {
    // "names the capture and the annotation, (let [i@Int i] …)". A closure's
    // captures are Any (§3.1), so (>= i n) and (+ i 1) dispatch at runtime.
    let out = diagnoses(
        "(defn lrange [i n] (lazy-seq (if (>= i n) nil (cons i (lrange (+ i 1) n)))))
         (println (into [] (lrange 0 3)))",
        &["`i`", "@Int"],
    );
    assert_eq!(out.lines().unwrap(), vec!["[0 1 2]"]);
}

#[test]
fn v3_a_lazy_seq_body_that_annotates_its_captures_is_silent() {
    silent(
        "(defn lrange [i n]
           (lazy-seq (let [i@Int i n@Int n] (if (>= i n) nil (cons i (lrange (+ i 1) n))))))
         (println (into [] (lrange 0 3)))",
    );
    silent("(defn wrap [xs] (lazy-seq (map inc xs))) (println (into [] (wrap (list 1 2))))");
}

// ---------------------------------------------------------------------------
// Levels, and silence where nothing is wrong
// ---------------------------------------------------------------------------

#[test]
fn v3_each_diagnostic_has_the_level_the_proposal_gives_it() {
    // §10 table, column "level".
    let level = |src: &str, needle: &str| -> String {
        let out = run(src);
        let diags = out.diagnostics();
        let hit = diags.iter().find(|d| d.to_lowercase().contains(needle));
        match hit {
            Some(d) => d.split(':').next().unwrap().to_string(),
            None => panic!("no diagnostic mentions `{needle}`\n--- program ---\n{src}\n--- diagnostics ---\n{diags:?}"),
        }
    };
    assert_eq!(level(&format!("{F} (println (do (map f xs) 5))"), "not used"), "warning");
    assert_eq!(
        level(&format!("{F} (println (let [s (map f xs)] (+ (count s) (reduce + 0 s))))"), "traversed twice"),
        "warning"
    );
    assert_eq!(level(&format!("{F} (def parsed (map f xs)) (println (count parsed))"), "recomputes"), "hint");
    assert_eq!(
        level(&format!("{F} (println (let [s (map f xs)] (doall s) (first s)))"), "still a view"),
        "warning"
    );
    assert_eq!(level(&format!("{F} (println (if (filter even? (range 3)) 1 2))"), "always"), "warning");
    assert_eq!(level(&format!("{F} {WALK} (println (walk-sum (map f xs) 0))"), "dispatch"), "hint");
    assert_eq!(level("(def v [1 2 3 4]) (println (first (filter even? v)))", "every element"), "hint");
    assert_eq!(level(&format!("{F} (println (reduce + 0 (map f (range 100000))))"), "into []"), "hint");
}

// ---------------------------------------------------------------------------
// 8. A partial consumer over an eager pipeline (the eager arm's own hazard)
// ---------------------------------------------------------------------------

#[test]
fn v3_a_partial_consumer_over_an_eager_pipeline_hints_at_lazy() {
    // "`filter` over a vector processes every element before `first` takes
    //  one. `(filter p (lazy v))` stops at the first match."
    let v = "(def v [1 2 3 4]) (def l (list 1 2 3 4))";
    let out = diagnoses(&format!("{v} (println (first (filter even? v)))"), &["filter", "every element", "first"]);
    assert!(out.diagnostics().join("\n").contains("(lazy"), "the hint should name (lazy …): {:?}", out.diagnostics());
    assert_eq!(out.lines().unwrap(), vec!["2"]);
    diagnoses(&format!("{v} {F} (println (take 2 (map f l)))"), &["map", "every element", "take"]);
    diagnoses(&format!("{v} {F} (println (nth (map f v) 1))"), &["map", "every element", "nth"]);
    diagnoses(&format!("{v} {F} (println (second (map f l)))"), &["map", "every element", "second"]);
    diagnoses(&format!("{v} (println (some even? (filter odd? v)))"), &["filter", "every element", "some"]);
    diagnoses(&format!("{v} {F} (println (into [] (take-while even? (map f v))))"), &["map", "every element", "take-while"]);
    diagnoses(&format!("{v} {F} (println (first (take 2 (map f v))))"), &["map", "every element", "take"]);
}

#[test]
fn guard_v3_a_partial_consumer_that_costs_nothing_extra_is_silent() {
    // The controls: nothing here builds a whole intermediate collection only
    // to read part of it. A pipeline split across two functions is not caught.
    let v = "(def v [1 2 3 4]) (def l (list 1 2 3 4))";
    silent_all(&[
        format!("{v} (println (first v))"),
        format!("{v} (println (take 2 l))"),
        format!("{v} (println (nth v 1))"),
        format!("{v} (println (count (filter even? v)))"),
        format!("{v} (println (reduce + 0 (filter even? l)))"),
        format!("{v} (println (into [] (filter even? v)))"),
        format!("{v} (defn evens [c] (filter even? c)) (println (first (evens v)))"),
    ]);
}

#[test]
fn v3_a_partial_consumer_over_a_lazy_pipeline_is_silent() {
    let v = "(def v [1 2 3 4])";
    silent_all(&[
        format!("{v} (println (first (filter even? (lazy v))))"),
        format!("{v} (println (take 2 (map inc (lazy v))))"),
        format!("{v} (println (first (filter even? (range))))"),
        format!("{v} (println (nth (map inc (range)) 3))"),
        format!("{v} (println (some even? (map inc (range 5))))"),
    ]);
}

// ---------------------------------------------------------------------------
// 9. A reduced pipeline that starts from a bounded range
// ---------------------------------------------------------------------------

#[test]
fn v3_a_reduced_pipeline_from_a_big_range_hints_at_the_typed_collection() {
    // "this pipeline starts from a lazy `(range n)`, so its elements are
    //  untyped. `(into [] (range n))` gives a typed eager collection."
    diagnoses(&format!("{F} (println (reduce + 0 (map f (range 100000))))"), &["range", "untyped", "into []"]);
    diagnoses(&format!("{F} (println (count (filter even? (map f (range 0 100000 2)))))"), &["range", "untyped", "into []"]);
    diagnoses(&format!("{F} (defn total [n] (reduce + 0 (map f (range n)))) (println (total 10))"), &["range", "untyped", "into []"]);
}

#[test]
fn v3_a_range_pipeline_that_is_small_bounded_or_already_typed_is_silent() {
    // §10: silent for a literal bound below 1000, when a partial consumer
    // bounds the pipeline, when the range has no transformer on it, and for
    // the spelling the hint recommends.
    silent_all(&[
        format!("{F} (println (reduce + 0 (map f (range 10))))"),
        format!("{F} (println (take 5 (map f (range 1000000))))"),
        format!("{F} (println (first (filter even? (map f (range 1000000)))))"),
        format!("{F} (println (reduce + 0 (range 100000)))"),
        format!("{F} (println (reduce + 0 (map f (into [] (range 100000)))))"),
        format!("{F} (println (reduce + 0 (map f (doall (range 100000)))))"),
        format!("{F} (println (first (map f (range))))"),
    ]);
}

#[test]
fn v3_idiomatic_pipelines_say_nothing() {
    // One program of ordinary code, every line of it the recommended
    // spelling: the whole thing compiles without a word. A partial consumer
    // takes from `(lazy v)`, and the only bounded ranges are small literals.
    silent(
        "(defn square [x] (* x x))
         (def v [1 2 3 4 5 6])
         (println (reduce + 0 (filter even? (map square v))))
         (println (into [] (take 3 (map square (range)))))
         (println (first (filter (fn [x] (> x 10)) (map square (range)))))
         (println (mapv square (remove even? v)))
         (println (count (filter even? v)))
         (doseq [x (take 2 (map square (lazy v)))] (println x))
         (run! println (take 1 (filter even? (lazy v))))
         (println (first (filter even? (lazy v))))
         (println (take 2 v))
         (println (first (rest v)))
         (def squares (doall (map square v)))
         (println (+ (count squares) (reduce + 0 squares)))
         (def naturals (range))
         (println (take 2 naturals))
         (println (for [x (range 3) :when (odd? x)] (square x)))
         (println (if (empty? (filter even? v)) :none :some))",
    );
}

#[test]
fn guard_v3_loading_the_standard_library_says_nothing() {
    // The prelude gains the lazy arms; its own definitions must not trip the
    // lints it ships with.
    silent("(println 1)");
}
