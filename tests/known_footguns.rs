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
             (if s (cons (first s) (cyc (- n 1) (rest s) orig)) \
                   (cons (first orig) (cyc (- n 1) (rest orig) orig))) \
             '())) \
         (defn cycx [n@Int coll] (let [s (seq coll)] (if s (cyc n s s) '()))) \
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

/// §9.2(g) — a `(if s (if p true (recur)) false)` walk fails to
/// runtime-specialize: "PHI node operands are not the same type", `i1` against
/// the recursive call's boxed dest, on the dynamic path only.
///
/// The prelude expresses `member?` through `any` to avoid it.
#[test]
#[ignore = "known bug: bool-vs-recursive-call phi fails to runtime-specialize"]
fn a_boolean_search_walk_specializes() {
    // The two-function shape is load-bearing: `mem` alone specializes fine.
    // The failure needs a caller that reaches it on the dynamic path — here
    // the `distinct` walk that found it originally.
    assert_survives(
        "(defn mem [x s] \
           (if s (if (= (first s) x) true (mem x (rest s))) false)) \
         (defn dh [s seen] \
           (if s \
             (if (mem (first s) seen) \
               (dh (rest s) seen) \
               (cons (first s) (dh (rest s) (cons (first s) seen)))) \
             '())) \
         (println (dh (seq [1 2 1 3]) '()))",
        "(1 2 3)",
        "the (if s (if p true (recur)) false) shape fails to runtime-specialize: \
         \"PHI node operands are not the same type\", i1 vs the recursive dest",
    );
}

/// **Not from the core-library work — found 2026-08-10 while checking whether
/// `assoc`/`dissoc` reach records, and the worst thing in this file.**
///
/// The map-only and set-only runtime helpers reinterpret their receiver's
/// `data` field as a `TlMap`/`TlSet` with **no tag check** — see
/// `runtime_map_dissoc`, which does `&*((*map_ptr).data as *const TlMap)`
/// unconditionally. Hand one a record (whose `data` is a `RecordLayout`) or a
/// vector (a `TlVector`) and it reads one type as another: immediate SIGSEGV,
/// no error, no message.
///
/// `required_arg_types` declares `[Map, Any]` for these, so the type system is
/// *supposed* to prevent it, and does not. Both layers are missing a guard.
///
/// This is reachable from an ordinary typo — `(keys [1 2])` — which makes it
/// the most loaded footgun currently in the language. It also strengthens the
/// case for the `Lookup`/`Associative` protocols in `core-stdlib.md` §6: a
/// dispatch miss is a clean "no method for (Vector, Int)" error, where a raw
/// primop is a crash.
#[test]
#[ignore = "known bug: map/set-only primops segfault on a wrong receiver"]
fn map_only_operators_reject_a_wrong_receiver() {
    for src in [
        "(deftype P [x@Int y@Int]) (println (dissoc (P. 1 2) :x))",
        "(deftype P [x@Int y@Int]) (println (keys (P. 1 2)))",
        "(deftype P [x@Int y@Int]) (println (merge (P. 1 2) {:z 3}))",
        "(println (keys [1 2]))",
        "(println (dissoc [1 2] 0))",
        "(println (union [1] #{2}))",
    ] {
        let (ok, out) = run(src);
        assert!(ok, "SEGFAULT (no tag check on the receiver): {src}\n{out}");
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
