//! Minimal repros for the memory-corruption bugs found while writing the core
//! library (`proposals/core-stdlib.md` §9.2).
//!
//! **These tests assert the CORRECT behaviour and therefore FAIL today.** They
//! are `#[ignore]`d so the suite stays green, and exist for two reasons:
//!
//! 1. Per `proposals/optional-types-open-problem.md` §0 — a known defect
//!    recorded only in a prose doc is a trap the next reader inherits. A
//!    runnable repro is the cheapest way to make one visible.
//! 2. All four look like ONE borrowed-vs-owned investigation. Whoever takes it
//!    on wants a test set, not four paragraphs to re-derive. This is it:
//!
//!        cargo test --test known_footguns -- --ignored --test-threads=1
//!
//! When a fix lands, drop the `#[ignore]` — do not weaken the assertion.
//!
//! Subprocess harness on purpose: these corrupt the heap, and the panic comes
//! back across the `extern "C"` boundary as a non-unwinding abort that
//! `catch_unwind` cannot contain. In-process they would take the whole test
//! binary down instead of failing one assertion.

mod common;
use common::run;

/// Assert `src` evaluates cleanly and prints `expected`, reporting a crash as
/// a normal test failure rather than an aborted process.
fn assert_survives(src: &str, expected: &str, bug: &str) {
    let (ok, out) = run(src);
    assert!(ok, "{bug}\n--- crashed evaluating ---\n{src}\n--- output ---\n{out}");
    assert!(out.contains(expected),
        "{bug}\n--- expected `{expected}` ---\n{src}\n--- output ---\n{out}");
}

/// §9.2(d) — one `let`-bound record handed to TWO parameters of a recursive
/// function is released once per parameter.
///
/// A list is immune (cons cells are not records), which is why the prelude's
/// `cycle` materializes to a list before stepping.
#[test]
#[ignore = "known bug: aliased record argument double-frees"]
fn aliased_record_argument_is_not_double_freed() {
    assert_survives(
        "(defn cyc [n@Int s orig] \
           (if (> n 0) \
             (if (empty? s) (cons (first orig) (cyc (- n 1) (rest orig) orig)) \
                   (cons (first s) (cyc (- n 1) (rest s) orig))) \
             '())) \
         (defn cycx [n@Int coll] (let [s (seq coll)] (if (empty? s) '() (cyc n s s)))) \
         (println (cycx 4 [1 2]))",
        "(1 2 1 2)",
        "aliased record arg: each param is released once, so a value bound to \
         two of them is released twice",
    );
}

/// §9.2(e) — a heap-collection accumulator that becomes `nil` is
/// over-released. A scalar accumulator is unaffected, and the same shape in a
/// DIRECT recursive call also fails, so this is not purely a closure-boundary
/// issue.
///
/// The prelude's `get-in` short-circuits on nil to avoid it.
#[test]
#[ignore = "known bug: heap accumulator becoming nil is over-released"]
fn accumulator_may_become_nil() {
    assert_survives(
        "(println (reduce (fn [acc x] nil) {:a 1} [:x]))",
        "nil",
        "heap accumulator → nil over-releases; note the scalar version \
         `(reduce (fn [acc x] nil) 5 [1])` is fine",
    );
}

/// §9.2(f) — `assoc` on a collection reached through an INDIRECT call
/// double-frees. Called directly in a recursive helper it is fine, which is
/// why `frequencies`/`group-by` work while the `reduce`-based
/// `update-vals`/`select-keys`/`merge-with`/`into` had to be rewritten.
#[test]
#[ignore = "known bug: assoc through a reducing fn double-frees"]
fn assoc_through_an_indirect_call_is_safe() {
    assert_survives(
        "(println (reduce (fn [acc k] (assoc acc k 1)) {} (list :a)))",
        "{:a 1}",
        "assoc through an indirect call double-frees; the direct form \
         `(defn h [m k] (assoc m k 1))` is fine",
    );
}

// NOTE — there is deliberately no `conj` test here.
//
// The prelude's original `into` (`(reduce (fn [acc x] (conj acc x)) to from)`)
// DID corrupt the heap on `(into #{} [1 1 2])`, and §9.2(f) first recorded the
// bug as "assoc/conj". On investigation `conj` does NOT reproduce in
// isolation: neither the inline `reduce`, nor the same code behind a separate
// `defn`, crashes. Only the PRELUDE-defined `into` did.
//
// So the honest claim is narrower than first written: `assoc` reproduces
// standalone and is tested above; the `conj` crash needs something about the
// prelude context (225 definitions compiled ahead of it) that has not been
// isolated, and may well be one of the other three bugs surfacing through
// `into` rather than a fourth. Left unasserted rather than shipped as a repro
// that does not repro.

/// §9.2(g) — a `(if s (if p true (recur)) false)` walk failed to
/// runtime-specialize: "PHI node operands are not the same type", `i1` against
/// the recursive call's boxed dest, on the dynamic path only.
///
/// **FIXED by `one-abi-source-of-truth.md` fix (b) A3** — the seam delivered
/// `Any^boxed` into a dest inferred `Bool^Native` and codegen had no
/// instruction telling it to reconcile them, so the raw ptr reached a native
/// phi. `normalize_seam_results` now lands it as an `Unbox`; the fixup counter
/// shows the pass firing on exactly this clone, and the repro fails at the
/// preceding commit. Kept here, un-`#[ignore]`d, as the regression guard.
///
/// The prelude still expresses `member?` through `any`; that is now a
/// preference rather than a workaround.
#[test]
fn a_boolean_search_walk_specializes() {
    // The two-function shape is load-bearing: `mem` alone specializes fine.
    // The failure needs a caller that reaches it on the dynamic path — here
    // the `distinct` walk that found it originally.
    assert_survives(
        "(defn mem [x s] \
           (if (empty? s) false (if (= (first s) x) true (mem x (rest s))))) \
         (defn dh [s seen] \
           (if (empty? s) \
             '() \
             (if (mem (first s) seen) \
               (dh (rest s) seen) \
               (cons (first s) (dh (rest s) (cons (first s) seen)))))) \
         (println (dh (seq [1 2 1 3]) '()))",
        "(1 2 3)",
        "the (if s (if p true (recur)) false) shape fails to runtime-specialize: \
         \"PHI node operands are not the same type\", i1 vs the recursive dest",
    );
}

/// **Not from the core-library work — found 2026-08-10 while checking whether
/// `assoc`/`dissoc` reach records, and the worst thing in this file.**
///
/// FIXED (2026-08-18): the map-only and set-only runtime helpers used to
/// reinterpret their receiver's `data` field as a `TlMap`/`TlSet` with no tag
/// check, so a record or a vector receiver was an immediate SIGSEGV with no
/// message. `receiver_tag_ok` in `runtime.rs` now guards every one of them
/// (same graceful-trap contract as `value_not_a_function_error_handler`):
/// the op records a runtime error and returns nil instead of crashing.
///
/// Still open, tracked separately: `required_arg_types` declares `[Map, Any]`
/// for these and the emit layer does not enforce it, so a statically-known
/// wrong receiver compiles and fails only at runtime. The protocol answer
/// (`Lookup`/`Associative`, core-stdlib.md §6) would make it a clean
/// compile-time "no method for (Vector, Int)" instead.
#[test]
fn map_only_operators_reject_a_wrong_receiver() {
    for (src, expected) in [
        ("(deftype P [x@Int y@Int]) (println (dissoc (P. 1 2) :x))",
         "dissoc: expected a Map, found Record"),
        ("(deftype P [x@Int y@Int]) (println (keys (P. 1 2)))",
         "keys: expected a Map, found Record"),
        ("(deftype P [x@Int y@Int]) (println (merge (P. 1 2) {:z 3}))",
         "merge: expected a Map, found Record"),
        ("(println (keys [1 2]))", "keys: expected a Map, found Vector"),
        ("(println (vals [1 2]))", "vals: expected a Map, found Vector"),
        ("(println (dissoc [1 2] 0))", "dissoc: expected a Map, found Vector"),
        ("(println (union [1] #{2}))", "union: expected a Set, found Vector"),
        ("(println (disj [1] 1))", "disj: expected a Set, found Vector"),
        ("(println (intersection [1] #{2}))",
         "intersection: expected a Set, found Vector"),
        ("(println (difference [1] #{2}))",
         "difference: expected a Set, found Vector"),
    ] {
        let (code, out, err) = common::run_with_stderr(src);
        assert!(code.is_some(),
            "SEGFAULT (no tag check on the receiver): {src}\n--- stdout ---\n{out}\n--- stderr ---\n{err}");
        assert!(err.contains(expected),
            "wrong receiver must produce a clean `{expected}` error: {src}\n--- stdout ---\n{out}\n--- stderr ---\n{err}");
    }
}

/// Sibling of the above: `assoc` on a record silently violates the record's
/// own declared field type. `(deftype P [x@Int])` then `(assoc (P. 1) :x "s")`
/// yields `#P{:x s}` — a `P` whose `x` is a String.
///
/// `core-stdlib.md` §6.3 originally asserted that a type-changing `assoc` was
/// a runtime error. It is not; it is silently accepted. Corrected there.
#[test]
#[ignore = "known bug: assoc on a record ignores the declared field type"]
fn assoc_on_a_record_respects_the_field_type() {
    let (ok, out) = run("(deftype P [x@Int]) (println (assoc (P. 1) :x \"str\"))");
    assert!(ok, "crashed: {out}");
    assert!(!out.contains("#P{:x str}"),
        "a type-changing assoc must not silently produce an ill-typed record: {out}");
}

/// A type predicate does not NARROW, so an unreachable branch used to be
/// compiled against the specialized type — `(keys x)` with a statically `Int`
/// receiver emitted `runtime_map_keys(i64)` and failed LLVM verification.
///
/// **FIXED by `one-abi-source-of-truth.md` fix (b)** — the trigger was always
/// the REP, not the type. The map/set operators read their receiver with a
/// bare `lookup_ssa_id` and handed whatever they found to a runtime helper;
/// they now declare it boxed (`Operator::boxed_arg_slots`), so a native
/// receiver is boxed by the recorded rep, the branch compiles, and it merely
/// traps if it is ever reached — which `receiver_tag_ok` already does
/// gracefully. Kept here, un-`#[ignore]`d, as the regression guard.
///
/// `pp-boxed` — the prelude's `(first (list x) nil)` union workaround — was
/// deleted with this, as this test's earlier note predicted. The OTHER half of
/// that note, `an_annotation_can_widen_the_representation`, is a separate bug
/// and remains open.
#[test]
fn a_dead_collection_branch_does_not_break_a_scalar_specialization() {
    assert_survives(
        "(defn pp [x] (if (map? x) (count (keys x)) (str x))) (println (pp 5))",
        "5",
        "a type predicate does not narrow, so `(keys x)` in the UNREACHABLE branch \
         is compiled with an Int receiver: runtime_map_keys(i64) fails verification");
}

/// The widening half of the annotation asymmetry, on its own.
///
/// `(@ x Int)` on an `Any` value inserts a checked unbox and works. `(@ x Any)`
/// on an `Int` should force the boxed representation and does nothing:
/// `TypeAssert` infers `current.meet(expected)`, `meet` with the top type is
/// the identity, and the coercion is then `Elide`.
#[test]
#[ignore = "known bug: an annotation cannot widen — (@ x Any) is elided"]
fn an_annotation_can_widen_the_representation() {
    assert_survives(
        "(println (get (inferred-type (@ 5 Any)) :rep))",
        ":Boxed",
        "(@ x Any) should force the boxed rep; it is dropped, so this says :Native");
}

/// A record's field boxes are over-released — masked today by a leak that
/// leaves a spare reference behind.
///
/// `MakeRecord` BORROWS its fields (`runtime_record_new` increfs each one), so
/// the box codegen mints inline for a NATIVE field sits at rc 1 + 1 with a
/// single owner. That is a real leak: maxRSS 92.8 MB at 200_000 records built,
/// 132.1 MB at 800_000, linear and unbounded. Its siblings do NOT have it —
/// `MakeVector`/`MakeMap`/`MakeSet`/`MakeList`/`MakeClosure` are all in
/// `Instruction::consumes`, so the constructor takes ownership.
///
/// **Moving that boxing into the IR (one-abi-source-of-truth.md fix (b)) makes
/// RSS flat AND corrupts the heap** — attempted 2026-08-24 and reverted. The
/// discriminating observation is in this test: binding the field and returning
/// it is FINE, and only the arithmetic breaks, because the bare bind stays
/// boxed while `(* r r)` unboxes and reads the LispVal's data field out of
/// freed memory. So the extra reference the leak leaves behind is masking an
/// over-release somewhere in the record field-read path.
///
/// The leak therefore cannot be fixed at `MakeRecord`: the double-decref has
/// to be found first. When it is, add the IR `Box` for `MakeRecord`'s args to
/// `TypeApplicator::normalize_operand_reps` and this test should pass with the
/// RSS staying flat.
///
/// NOTE this test passes TODAY — the leak masks the bug. It is `#[ignore]`d
/// because it is a placeholder for the real assertion (flat RSS) that cannot
/// be written until the over-release is fixed.
#[test]
#[ignore = "known bug: MakeRecord leaks one box per native field; fixing it exposes an over-release"]
fn a_record_field_box_is_not_over_released() {
    assert_survives(
        "(defsum Shape (Circle [r@Int]) (Rect [w@Int h@Int])) \
         (def area (fn [s] (match s (Circle [r] (* r r)) (Rect [w h] (* w h))))) \
         (println (area (Circle 3)))",
        "9",
        "with MakeRecord's field boxing moved into the IR this reads freed memory \
         and answers 2043; the bare bind `(Circle [r] r)` stays correct because it \
         never unboxes");
}
