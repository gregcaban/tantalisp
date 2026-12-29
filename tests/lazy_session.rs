//! Lazy sequences: what a trap leaves behind (`lazy-seqs.md` §9, gate 19).
//!
//! A trap abandons the top-level form, so "what happens on the NEXT form" can
//! only be asked of a session that outlives the trap. The piped binary stops
//! at the first error; these tests therefore drive `Tantalisp::eval` in
//! process, one form per call. They are kept apart from the subprocess suites
//! because a crash here takes this whole test binary down with it.
//!
//! Every test here fails until its phase lands. Plan: `docs/lazy-seqs-test-plan.md`.
//!
//!     cargo test --test lazy_session -- --test-threads=1

use std::sync::{Mutex, MutexGuard};
use tantalisp::Tantalisp;

/// LLVM contexts must not be used from two threads of one process at once
/// (`bin/test_all.sh`). The lock makes that true whatever `--test-threads` is.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn session() -> (MutexGuard<'static, ()>, Tantalisp<'static>) {
    let guard = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    (guard, Tantalisp::new(false, false, false).expect("init with prelude"))
}

#[track_caller]
fn ok(ts: &mut Tantalisp<'_>, src: &str, expected: &str) {
    let got = ts.eval(src).unwrap_or_else(|e| panic!("evaluating `{src}` failed: {e}"));
    assert_eq!(got, expected, "evaluating `{src}`");
}

/// `src` is an error whose message contains every needle, case ignored.
#[track_caller]
fn err(ts: &mut Tantalisp<'_>, src: &str, needles: &[&str]) -> String {
    let msg = match ts.eval(src) {
        Ok(v) => panic!("`{src}` answered `{v}`, expected an error"),
        Err(e) => e.to_string(),
    };
    for needle in needles {
        assert!(msg.to_lowercase().contains(&needle.to_lowercase()), "the error of `{src}` does not mention `{needle}`: {msg}");
    }
    msg
}

// ---------------------------------------------------------------------------
// A view has no state to poison
// ---------------------------------------------------------------------------

#[test]
fn v2_a_view_over_a_trapping_function_traps_again_and_is_not_poisoned() {
    // Gate 19, last sentence. Every traversal reports the function's own
    // error; nothing about the view changed.
    let (_guard, mut ts) = session();
    ts.eval("(def n (atom 0))").unwrap();
    ts.eval("(def s (map (fn [x] (do (swap! n inc) (first (rest (list x))))) (lazy (list 1 2))))").unwrap();
    let first = err(&mut ts, "(first s)", &["empty"]);
    let second = err(&mut ts, "(first s)", &["empty"]);
    assert_eq!(first, second, "a view reports the same error on every traversal");
    assert!(!second.to_lowercase().contains("lazy seq"), "a view is not a lazy-seq cell: {second}");
    ok(&mut ts, "@n", "2");
    ok(&mut ts, "(+ 1 2)", "3");
}

#[test]
fn v2_a_view_calls_a_redefined_global_function_as_it_is_now() {
    // §9's example: the retry behaviour of Clojure, for free.
    let (_guard, mut ts) = session();
    ts.eval("(defn parse [x] (first (rest (list x))))").unwrap();
    ts.eval("(def lines (list 1 2 3))").unwrap();
    ts.eval("(def s (map parse (lazy lines)))").unwrap();
    err(&mut ts, "(first s)", &["empty"]);
    ts.eval("(defn parse [x] (* x 10))").unwrap();
    ok(&mut ts, "(first s)", "10");
    ok(&mut ts, "(into [] s)", "[10 20 30]");
}

#[test]
fn v2_a_view_that_trapped_part_way_can_be_traversed_again() {
    let (_guard, mut ts) = session();
    ts.eval("(def limit (atom 2))").unwrap();
    ts.eval("(def s (map (fn [x] (if (> x @limit) (first (list)) x)) (lazy (list 1 2 3))))").unwrap();
    err(&mut ts, "(into [] s)", &["empty"]);
    ok(&mut ts, "(into [] (take 2 s))", "[1 2]");
    ts.eval("(reset! limit 9)").unwrap();
    ok(&mut ts, "(into [] s)", "[1 2 3]");
}

// ---------------------------------------------------------------------------
// A lazy-seq cell whose realization trapped is poisoned
// ---------------------------------------------------------------------------

#[test]
fn v6_gate_19_a_failed_realization_poisons_the_cell() {
    // "(def s (lazy-seq (first '()))), (first s) traps; a second (first s) in
    // a later form reports the failed realization."
    let (_guard, mut ts) = session();
    ts.eval("(def n (atom 0))").unwrap();
    ts.eval("(def s (lazy-seq (swap! n inc) (first (list))))").unwrap();
    err(&mut ts, "(first s)", &["empty"]);
    // The text is the proposal's: one message for both things it can mean.
    let again = err(&mut ts, "(first s)", &["lazy seq", "failed"]);
    assert!(again.to_lowercase().contains("being realized"), "{again}");
    err(&mut ts, "(empty? s)", &["lazy seq", "failed"]);
    err(&mut ts, "(rest s)", &["lazy seq", "failed"]);
    err(&mut ts, "(count s)", &["lazy seq", "failed"]);
    err(&mut ts, "(into [] (map inc s))", &["lazy seq", "failed"]);
    ok(&mut ts, "@n", "1");
    // "a def'd lazy-seq whose realization failed has to be rebuilt".
    ts.eval("(def s (lazy-seq (list 1 2)))").unwrap();
    ok(&mut ts, "(first s)", "1");
}

#[test]
fn v6_only_the_cell_that_failed_is_poisoned() {
    let (_guard, mut ts) = session();
    ts.eval("(def t (lazy-seq (cons 1 (lazy-seq (cons 2 (lazy-seq (first (list))))))))").unwrap();
    ok(&mut ts, "(first t)", "1");
    ok(&mut ts, "(first (rest t))", "2");
    err(&mut ts, "(first (rest (rest t)))", &["empty"]);
    err(&mut ts, "(first (rest (rest t)))", &["lazy seq", "failed"]);
    err(&mut ts, "(count t)", &["lazy seq", "failed"]);
    ok(&mut ts, "(first t)", "1");
    ok(&mut ts, "(first (rest t))", "2");
    ok(&mut ts, "(into [] (take 2 t))", "[1 2]");
}

#[test]
fn v6_a_cached_view_that_fails_part_way_keeps_what_it_had_realized() {
    let (_guard, mut ts) = session();
    ts.eval("(def n (atom 0))").unwrap();
    ts.eval("(def s (lazy-seq (map (fn [x] (do (swap! n inc) (if (= x 3) (first (list)) (* x 10)))) (lazy (list 1 2 3 4)))))")
        .unwrap();
    ok(&mut ts, "(first s)", "10");
    ok(&mut ts, "(into [] (take 2 s))", "[10 20]");
    err(&mut ts, "(into [] s)", &["empty"]);
    err(&mut ts, "(into [] s)", &["lazy seq", "failed"]);
    ok(&mut ts, "(into [] (take 2 s))", "[10 20]");
    ok(&mut ts, "@n", "3");
}

#[test]
fn v6_a_re_entrant_force_is_an_error_and_the_session_goes_on() {
    let (_guard, mut ts) = session();
    ts.eval("(def cell (atom nil))").unwrap();
    // `reset!` answers what it stored, and a session displays every form's
    // value, which for a lazy seq means walking it (§12 "Printing"): the
    // form answers nil here so that the force under test is the next one.
    ts.eval("(do (reset! cell (lazy-seq (list (first @cell)))) nil)").unwrap();
    err(&mut ts, "(first @cell)", &["lazy seq", "being realized"]);
    ok(&mut ts, "(+ 1 2)", "3");
    ok(&mut ts, "(first (lazy-seq (list 7)))", "7");
}

// ---------------------------------------------------------------------------
// Stacked layers (P5)
// ---------------------------------------------------------------------------

#[test]
fn p5_a_stack_depth_trap_leaves_the_session_usable() {
    // §11: "turns this into an ordinary trap". Ordinary means the next form runs.
    let (_guard, mut ts) = session();
    ts.eval("(def stacked (reduce (fn [acc x] (concat acc (list x))) (lazy (list)) (range 20000)))").unwrap();
    err(&mut ts, "(first stacked)", &["doall"]);
    ok(&mut ts, "(+ 1 2)", "3");
    ok(&mut ts, "(first (concat (list 1) (list 2)))", "1");
    ok(&mut ts, "(reduce + 0 (map inc (range 10)))", "55");
}
