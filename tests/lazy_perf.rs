//! Lazy sequences: performance regressions (`lazy-seqs.md` §3, gate 21).
//!
//! The proposal's cost claims are factors, not milliseconds, so each test
//! times two things IN ONE PROCESS with `(nano-time)` and asserts their
//! ratio. A slow or throttled machine moves both sides together
//! (`docs/benchmarking.md`), so the ratio survives where an absolute budget
//! would not. Every bound leaves a wide margin over the measured figure it
//! quotes: these catch a change of complexity class or a lost fast path, not
//! a 20% drift. Constant factors are tracked by the `lazyseq` entries of the
//! benchmark suite (`cargo run -p tbench --release -- run --suite lazyseq`).
//!
//! Run these against the RELEASE binary; the default test build is unoptimized:
//!
//!     cargo build --release
//!     TANTALISP_BIN=target/release/tantalisp cargo test --test lazy_perf
//!
//! `v` and `xs` are a vector and a list. A pipeline over them directly takes
//! the eager arm; the lazy-arm measurements go through `(lazy v)`, `(lazy xs)`
//! or a range.
//!
//! Every test here fails until its phase lands, except those named `guard_…`.
//! Plan: `docs/lazy-seqs-test-plan.md`.

mod common;
use common::lazy::*;

/// `(best-of k thunk)`: the fastest of k timed calls, in nanoseconds.
/// `(times k thunk)`: call it k times, for workloads too short to time once.
const TIMING: &str = "
(defn time-of [thunk] (let [t0 (nano-time) r (thunk) t1 (nano-time)] (- t1 t0)))
(defn best-loop [k@Int thunk best] (if (> k 0) (recur (- k 1) thunk (min2 best (time-of thunk))) best))
(defn best-of [k@Int thunk] (best-loop k thunk 9000000000000000000))
(defn times [k@Int thunk] (if (> k 0) (do (thunk) (recur (- k 1) thunk)) nil))
(def v (into [] (range 20000)))
(def xs (into (list) (range 20000)))
";

/// One measurement at a time: a child that shares its cores with nine others
/// measures the others. The test binary may still run its tests on many threads.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn timings(body: &str) -> Vec<f64> {
    let _quiet = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    printed_ints(&format!("{TIMING}\n{body}"), LONG_TIMEOUT).into_iter().map(|n| n.max(1) as f64).collect()
}

#[test]
fn perf_find_first_does_not_pay_for_the_whole_collection() {
    // §3.2, §3.4 and gate 25: (first (filter big? (map inc (lazy v)))), match
    // at element 11 of 20 000, is 36–55 µs against 15–31 ms for a full pass:
    // about 500×. `(lazy …)` is what buys it; without it the find IS the
    // full pass.
    let t = timings(
        "(defn big? [x] (> x 10))
         (println (best-of 5 (fn [] (reduce + 0 (map inc v)))))
         (println (best-of 5 (fn [] (times 100 (fn [] (first (filter big? (map inc (lazy v)))))))))
         (println (best-of 5 (fn [] (reduce + 0 (map inc xs)))))
         (println (best-of 5 (fn [] (times 100 (fn [] (first (filter big? (map inc (lazy xs)))))))))",
    );
    let (full_v, find_v, full_l, find_l) = (t[0], t[1] / 100.0, t[2], t[3] / 100.0);
    assert!(full_v / find_v >= 50.0, "vector: find-first {find_v:.0} ns, full pass {full_v:.0} ns, only {:.1}x apart", full_v / find_v);
    assert!(full_l / find_l >= 50.0, "list: find-first {find_l:.0} ns, full pass {full_l:.0} ns, only {:.1}x apart", full_l / find_l);
}

#[test]
fn perf_take_of_a_long_pipeline_does_not_pay_for_the_whole_collection() {
    // §3.4: (reduce + 0 (take 10 (map inc (lazy v)))) is 54–59 µs against
    // 15–19 ms for the same over the bare vector: about 300×.
    let t = timings(
        "(println (best-of 5 (fn [] (reduce + 0 (filter even? (map inc v))))))
         (println (best-of 5 (fn [] (times 100 (fn [] (reduce + 0 (take 10 (filter even? (map inc (lazy v))))))))))
         (println (best-of 5 (fn [] (times 100 (fn [] (into [] (take 10 (map inc (lazy xs)))))))))",
    );
    let (full, take, into) = (t[0], t[1] / 100.0, t[2] / 100.0);
    assert!(full / take >= 50.0, "take 10: {take:.0} ns, full pass {full:.0} ns, only {:.1}x apart", full / take);
    assert!(full / into >= 50.0, "into of take 10: {into:.0} ns, full pass {full:.0} ns, only {:.1}x apart", full / into);
}

#[test]
fn perf_a_fused_reduce_beats_stepping_the_same_view() {
    // §3.2, the same record consumed two ways: 27–32 ms fused against
    // 78–94 ms stepped over a list, 52–57 against 95–100 over a vector.
    // If these come out equal, `reduce` is walking the cursor.
    let t = timings(&format!(
        "{WALK}
         (println (best-of 7 (fn [] (reduce + 0 (filter even? (map inc (lazy xs)))))))
         (println (best-of 7 (fn [] (walk-sum (filter even? (map inc (lazy xs))) 0))))
         (println (best-of 7 (fn [] (reduce + 0 (filter even? (map inc (lazy v)))))))
         (println (best-of 7 (fn [] (walk-sum (filter even? (map inc (lazy v))) 0))))"
    ));
    assert!(t[0] <= t[1] * 0.8, "list: fused reduce {:.0} ns, cursor walk {:.0} ns", t[0], t[1]);
    assert!(t[2] <= t[3] * 0.8, "vector: fused reduce {:.0} ns, cursor walk {:.0} ns", t[2], t[3]);
}

#[test]
fn perf_a_fused_pipeline_costs_a_small_factor_over_the_hand_written_loop() {
    // §3.3, fact 1: the baseline is one dynamic call per element and a fused
    // view adds one or two more: measured 1.0–1.6× today's eager pipeline.
    // Today's eager pipeline is itself about 6× the hand-fused reduce below
    // (measured on feat/atoms, release build), so the proposal's figure puts
    // the fused view near 10× and the bound is 15×.
    let t = timings(
        "(println (best-of 7 (fn [] (reduce (fn [acc x] (let [y (+ x 1)] (if (even? y) (+ acc y) acc))) 0 v))))
         (println (best-of 7 (fn [] (reduce + 0 (filter even? (map inc (lazy v)))))))
         (println (best-of 7 (fn [] (reduce (fn [acc x] (+ acc (+ x 1))) 0 (range 20000)))))
         (println (best-of 7 (fn [] (reduce + 0 (map inc (range 20000))))))",
    );
    assert!(t[1] <= t[0] * 15.0, "vector: fused pipeline {:.0} ns is {:.1}x the hand-written reduce ({:.0} ns)", t[1], t[1] / t[0], t[0]);
    assert!(t[3] <= t[2] * 15.0, "range: fused pipeline {:.0} ns is {:.1}x the hand-written reduce ({:.0} ns)", t[3], t[3] / t[2], t[2]);
}

#[test]
fn guard_perf_the_eager_pipeline_costs_a_small_factor_over_the_hand_written_loop() {
    // Gate 22: the eager arm is unchanged. Today's pipeline over a vector is
    // about 6× the hand-fused reduce (measured on feat/atoms, release build);
    // the bound is the same 15× the fused view gets.
    let t = timings(
        "(println (best-of 7 (fn [] (reduce (fn [acc x] (let [y (+ x 1)] (if (even? y) (+ acc y) acc))) 0 v))))
         (println (best-of 7 (fn [] (reduce + 0 (filter even? (map inc v))))))
         (println (best-of 7 (fn [] (reduce (fn [acc x] (let [y (+ x 1)] (if (even? y) (+ acc y) acc))) 0 xs))))
         (println (best-of 7 (fn [] (reduce + 0 (filter even? (map inc xs))))))",
    );
    assert!(t[1] <= t[0] * 15.0, "vector: eager pipeline {:.0} ns is {:.1}x the hand-written reduce ({:.0} ns)", t[1], t[1] / t[0], t[0]);
    assert!(t[3] <= t[2] * 15.0, "list: eager pipeline {:.0} ns is {:.1}x the hand-written reduce ({:.0} ns)", t[3], t[3] / t[2], t[2]);
}

#[test]
fn perf_a_pipeline_over_a_collected_range_is_no_slower_as_a_vector_than_as_a_list() {
    // Gate 23: `(into [] (range n))` is the recommended typed collection, so
    // it must not be the slow one. Measured on the spike: 0.47 s for the
    // vector against 0.58 s for the list `doall` builds. The build is timed
    // too: without in-place `conj` it copies the vector once per element.
    let t = timings(
        "(def cv (into [] (range 20000)))
         (def cl (doall (range 20000)))
         (println (best-of 7 (fn [] (reduce + 0 (filter even? (map inc cl))))))
         (println (best-of 7 (fn [] (reduce + 0 (filter even? (map inc cv))))))
         (println (best-of 7 (fn [] (count (doall (range 20000))))))
         (println (best-of 7 (fn [] (count (into [] (range 20000))))))",
    );
    assert!(t[1] <= t[0] * 1.3, "pipeline over the vector {:.0} ns, over the list {:.0} ns", t[1], t[0]);
    assert!(t[3] <= t[2] * 1.5, "building the vector {:.0} ns, building the list {:.0} ns", t[3], t[2]);
}

#[test]
fn perf_a_range_is_created_and_counted_in_constant_time() {
    // §6: "(range n) is O(1) to create whatever n is".
    let t = timings(
        "(println (best-of 5 (fn [] (times 1000 (fn [] (range 10))))))
         (println (best-of 5 (fn [] (times 1000 (fn [] (range 1000000000))))))
         (println (best-of 5 (fn [] (times 1000 (fn [] (count (range 10)))))))
         (println (best-of 5 (fn [] (times 1000 (fn [] (count (range 1000000000)))))))",
    );
    assert!(t[1] <= t[0] * 5.0, "creating (range 1000000000) costs {:.1}x creating (range 10)", t[1] / t[0]);
    assert!(t[3] <= t[2] * 5.0, "counting (range 1000000000) costs {:.1}x counting (range 10)", t[3] / t[2]);
}

#[test]
fn perf_a_fused_reduce_scales_linearly() {
    // §3.2: 2 000 000 elements through map → filter → reduce at 1.35 µs each,
    // where today's eager pipeline overflows the stack near 200 000.
    let t = timings(
        "(println (best-of 3 (fn [] (reduce + 0 (filter even? (map inc (range 200000)))))))
         (println (best-of 3 (fn [] (reduce + 0 (filter even? (map inc (range 2000000)))))))",
    );
    assert!(t[1] <= t[0] * 20.0, "10x the elements took {:.1}x the time", t[1] / t[0]);
}

#[test]
fn perf_a_second_traversal_of_a_lazy_seq_does_not_recompute() {
    // §7 "Memory": the reason to write (lazy-seq (map slow xs)).
    let t = timings(
        "(defn slow [x] (loop [i 0 a x] (if (< i 300) (recur (+ i 1) (+ a 1)) a)))
         (def cached (lazy-seq (map slow (range 5000))))
         (println (time-of (fn [] (reduce + 0 cached))))
         (println (best-of 3 (fn [] (reduce + 0 cached))))
         (reduce + 0 (map slow (range 5000)))
         (def view (map slow (range 5000)))
         (println (time-of (fn [] (reduce + 0 view))))
         (println (best-of 3 (fn [] (reduce + 0 view))))",
    );
    assert!(t[1] <= t[0] / 3.0, "first traversal {:.0} ns, second {:.0} ns: the cell is not remembering", t[0], t[1]);
    // The control: the uncached view pays again (gate 6), so the saving above is the cache's.
    // An equal pipeline is reduced once before `view` is timed: the first
    // reduction of a new pipeline shape also pays for compiling it, which
    // made a view's second traversal look cheap for a reason that is not
    // remembering.
    assert!(t[3] >= t[2] / 3.0, "a view's second traversal ({:.0} ns) was far cheaper than its first ({:.0} ns)", t[3], t[2]);
}

#[test]
fn perf_a_memoized_cell_per_element_stays_within_its_measured_cost() {
    // §3.1: a thunk and a cell per element is 15–45× the eager pipeline.
    // That is the accepted price of asking for memory; 150× is the tripwire
    // for it turning into something else.
    let t = timings(
        "(println (best-of 5 (fn [] (reduce + 0 (map inc (range 20000))))))
         (println (best-of 5 (fn [] (reduce + 0 (lazy-seq (map inc (range 20000)))))))
         (defn lrange [i n] (lazy-seq (if (>= i n) nil (cons i (lrange (+ i 1) n)))))
         (println (best-of 5 (fn [] (reduce + 0 (lrange 0 20000)))))",
    );
    assert!(t[1] <= t[0] * 150.0, "a cached pass is {:.0}x a fused pass", t[1] / t[0]);
    assert!(t[2] <= t[0] * 150.0, "a hand-written lazy range is {:.0}x a fused pass", t[2] / t[0]);
}

#[test]
fn perf_a_self_referential_lazy_seq_is_linear_in_time() {
    // Gate 16, timed. 8x the index: linear is 8x, quadratic is 64x.
    let t = timings(
        "(def nats-a (lazy-seq (cons 0 (map inc nats-a))))
         (def nats-b (lazy-seq (cons 0 (map inc nats-b))))
         (println (time-of (fn [] (nth nats-a 2000))))
         (println (time-of (fn [] (nth nats-b 16000))))",
    );
    assert!(t[1] <= t[0] * 28.0, "8x the index took {:.1}x the time", t[1] / t[0]);
}

#[test]
fn perf_stepping_a_view_costs_a_bounded_factor_per_layer() {
    // §3.3, fact 3: a layer with Any fields costs about 1.8 µs per element on
    // a seq walk, against 0.8–0.9 µs for the bare walk: 2–5× per pipeline in
    // §5's table. The bound is 12× for one layer and 30× for three.
    let t = timings(&format!(
        "{WALK}
         (println (best-of 5 (fn [] (walk-sum (seq v) 0))))
         (println (best-of 5 (fn [] (walk-sum (map inc (lazy v)) 0))))
         (println (best-of 5 (fn [] (walk-sum (map inc (map inc (map inc (lazy v)))) 0))))"
    ));
    assert!(t[1] <= t[0] * 12.0, "one view layer is {:.1}x the bare walk", t[1] / t[0]);
    assert!(t[2] <= t[0] * 30.0, "three view layers are {:.1}x the bare walk", t[2] / t[0]);
}
