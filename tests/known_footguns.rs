//! Minimal repros for the memory-corruption bugs found while writing the core
//! library (`proposals/core-stdlib.md` §9.2).
//!
//! **2026-08-25 (branch close-out): the refcount cluster is CLOSED.** The
//! "ONE borrowed-vs-owned investigation" hunch was nearly right — it was TWO
//! mechanical bugs in `RefCountOptimizer`/`needs_rc`, not an ownership-model
//! flaw: (1) the release loop counted uses per SLOT, so a value passed twice
//! to one instruction (aliased args, `(* r r)`) was released twice; (2)
//! `Type::needs_rc` said boxed `Map`/`Set` need no RC, making Map-typed SSAs
//! invisible to the pass while the same values got full RC traffic wherever
//! they were `Any`-typed. Fixing (1) also unblocked the MakeRecord field-box
//! leak fix that (1) had corrupted. The formerly-`#[ignore]`d tests now run
//! un-ignored as regression guards — do not weaken their assertions.
//!
//! Still `#[ignore]`d, still open (not a refcount bug):
//! `an_annotation_can_widen_the_representation` (design problem —
//! `proposals/annotation-widening-open-problem.md`).
//!
//!        cargo test --test known_footguns -- --ignored --test-threads=1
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
/// function was released once per parameter.
///
/// **FIXED 2026-08-25 (branch close-out)** — `Instruction::uses()` preserves
/// argument SLOTS, so a value passed twice appeared twice, and
/// `RefCountOptimizer::insert_ref_count_instr`'s release loop pushed its
/// last-use Release once per occurrence. The loop now dedups per VALUE.
/// The prelude's `cycle` no longer needs its materialize-to-list workaround
/// (kept for now; it is merely a preference).
#[test]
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

/// §9.2(e) — a heap-collection accumulator replaced through a seq-walking
/// recursion was over-released. The `nil` in the original report was a red
/// herring: replacing the accumulator with a FRESH MAP crashed identically,
/// and so did the direct (closure-free) form.
///
/// **FIXED 2026-08-25 (branch close-out)** — `Type::needs_rc` said a boxed
/// `Map`/`Set` needs NO refcounting (an arm carried forward mechanically for
/// years; `Vector` sat in the `true` list all along). Every Map-typed SSA was
/// invisible to the RefCountOptimizer while the same VALUE flowing through an
/// `Any`-typed SSA got full retain/release traffic: a specialized clone's
/// borrowed `Map` param flowed into its return phi WITHOUT the
/// ownership-transfer retain, the caller's `Any`-typed dest released it, and
/// the accumulator was freed while still referenced. Map/Set (and Protocol)
/// now refcount like Vector. The prelude's `get-in` nil short-circuit is no
/// longer load-bearing.
#[test]
fn accumulator_may_become_nil() {
    assert_survives(
        "(println (reduce (fn [acc x] nil) {:a 1} [:x]))",
        "nil",
        "heap accumulator → nil over-releases; note the scalar version \
         `(reduce (fn [acc x] nil) 5 [1])` is fine",
    );
}

/// §9.2(f) — `assoc` on a collection reached through an INDIRECT call
/// double-freed. Same root as (e) above — the receiver map crossed between
/// `Map`-typed SSAs (no RC) and `Any`-typed SSAs (full RC) and the imbalance
/// was an over-release. **FIXED 2026-08-25** by the same `needs_rc` change.
/// The `reduce`-based `update-vals`/`select-keys`/`merge-with`/`into`
/// rewrites can be reverted to their natural forms when next touched.
#[test]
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
fn assoc_on_a_record_respects_the_field_type() {
    let decls = "(deftype P [x@Int]) (deftype Q [f@Float p@P n]) ";
    let (code, out, err) = common::run_with_stderr(&format!("{decls}(println (assoc (P. 1) :x \"str\"))"));
    let all = format!("{out}{err}");
    assert!(code.is_some(), "crashed: {all}");
    assert!(!all.contains("#P{:x str}"),
        "a type-changing assoc must not silently produce an ill-typed record: {all}");
    assert!(all.contains("cannot assoc :x on P — the field is declared Int, got String"), "got: {all}");

    let (_, out, err) = common::run_with_stderr(&format!("{decls}(println (assoc (Q. 1.5 (P. 1) 2) :f 3))"));
    assert!(format!("{out}{err}").contains("the field is declared Float, got Int"));
    let (_, out, err) = common::run_with_stderr(&format!("{decls}(println (assoc (Q. 1.5 (P. 1) 2) :p (Q. 1.5 (P. 1) 2)))"));
    assert!(format!("{out}{err}").contains("the field is declared P, got Q"));

    let arrs = "(deftype B [a@(Array Float)]) ";
    let (_, out, err) = common::run_with_stderr(&format!("{arrs}(println (assoc (B. (make-array Float 2)) :a (make-array Int 2)))"));
    assert!(format!("{out}{err}").contains("cannot assoc :a on B"), "got: {out}{err}");
    assert!(format!("{out}{err}").contains("the field is declared Array<Float>, got Array<Int>"), "got: {out}{err}");
    let (code, out, err) = common::run_with_stderr(&format!("{arrs}(println (alength (.a (assoc (B. (make-array Float 2)) :a (make-array Float 3)))))"));
    assert!(code == Some(0) && out.contains('3') && !format!("{out}{err}").contains("cannot assoc"), "got: {out}{err}");

    assert_survives(&format!("{decls}(println (assoc (P. 1) :x 7))"), "#P{:x 7}", "same-type assoc");
    assert_survives(&format!("{decls}(println (assoc (Q. 1.5 (P. 1) 2) :p (P. 9)))"),
        "#Q{:f 1.5 :p #P{:x 9} :n 2}", "record-typed field");
    assert_survives(&format!("{decls}(println (assoc (Q. 1.5 (P. 1) 2) :n \"s\"))"),
        "#Q{:f 1.5 :p #P{:x 1} :n s}", "unannotated field takes anything");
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

/// A record's field boxes were over-released — masked by a leak that left a
/// spare reference behind. **BOTH halves FIXED 2026-08-25 (branch close-out).**
///
/// The leak: `MakeRecord` BORROWS its fields (`runtime_record_new` increfs
/// each one), so the box codegen minted inline for a NATIVE field sat at
/// rc 1 + 1 with a single owner — one leaked box per native field, linear and
/// unbounded (was 92.8 MB at 200k records, 132.1 MB at 800k). Fixed the way
/// `one-abi-source-of-truth.md` fix (b) prescribed: `normalize_operand_reps`
/// now inserts an `Instruction::Box` for `MakeRecord`'s args, so
/// `RefCountOptimizer` places the release. Re-measured: maxRSS 81.0 MB at
/// 200k vs 80.2 MB at 800k — flat.
///
/// The over-release the 2026-08-24 attempt exposed (this exact repro answered
/// 2043 from freed memory) was the duplicate-operand release bug: `(* r r)`
/// is `Mul(%r, %r)`, `uses()` listed `%r` twice, and the release loop pushed
/// TWO Releases at one last use. The bare bind `(Circle [r] r)` was fine
/// because it uses `%r` once. Fixed by the per-VALUE dedup in
/// `insert_ref_count_instr` — the same fix as the aliased-argument test
/// above, which is why the two bugs always were one investigation.
#[test]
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

/// Wolf3D bug (c), isolated (2026-09-24): Int colour channels through a
/// closure doing Float math. `shade-table`'s lambda captures `rgb`, a
/// `Vector<Int>`, and `(* (nth rgb 0) f)` with a Float `f` should coerce the
/// Int; instead a checked Float unbox met an Int box — "type assertion
/// failed — value has tag 0, expected tag 11". FIXED 2026-11-02: not a
/// capture bug — any BOXED `Any`/union operand of a Float-flavoured binop went
/// through `unbox_float`, a one-tag check. `get_float_operand` now promotes a
/// boxed number on its tag (`boxed_number_to_f64`), the rule the native float
/// slot already followed. The field is read through `red`'s annotated param
/// because `(.r x)` on a struct typed `Any` is a separate open bug (Wolf3D d).
#[test]
fn int_channels_through_a_float_closure_do_not_trap() {
    assert_survives(
        "(defnativestruct Color [r@U8 g@U8 b@U8 a@U8]) \
         (defnative lround [x@F64] I64) \
         (def STYLES [[112 112 112] [40 56 140]]) \
         (def LEVELS 8) \
         (defn shade-color [rgb f] \
           (Color. (lround (* (nth rgb 0) f)) (lround (* (nth rgb 1) f)) (lround (* (nth rgb 2) f)) 255)) \
         (defn shade-table [rgb k] \
           (into [] (map (fn [l] (shade-color rgb (* k (/ (+ l 1.0) LEVELS)))) (range LEVELS)))) \
         (def WALL_SHADES (into [] (map (fn [rgb] (shade-table rgb 1.0)) STYLES))) \
         (defn red [c@Color] (.r c)) \
         (println (red (nth (nth WALL_SHADES 1) 7)))",
        "40",
        "Int vector elements captured into Float math trap on a checked Float unbox",
    );
}

/// Wolf3D bug (g): `(sort-by f coll)` with Float keys answered its input
/// unsorted. `sort-by`'s comparator calls the CAPTURED `f`, so both operands
/// of its `<` are indirect-call results typed `Any`; with no Float operand in
/// sight codegen took the Int flavour, the checked unbox trapped on the Float
/// key, `<` answered nil at every comparison and the merge kept the input
/// order. FIXED 2026-11-03: a comparison whose operands have no static numeric
/// flavour dispatches at runtime, as arithmetic on `Any` operands already did.
#[test]
fn sort_by_with_float_keys_sorts() {
    assert_survives(
        "(println (list (sort-by (fn [x] (- 0.0 x)) [1.0 3.0 2.0]) (sort-by (fn [x] x) (list 2.5 1.5))))",
        "((3.0 2.0 1.0) (1.5 2.5))",
        "a comparison of two Any operands takes the Int flavour and traps on a Float",
    );
}

#[test]
fn a_boxed_int_operand_promotes_into_float_arithmetic() {
    assert_survives(
        "(defn t [x] ((fn [l] (* x 0.5)) 1)) \
         (println (list (t 112) (* (first (list 112 \"a\")) 0.5) (< (first (list 112 \"a\")) 0.5) \
                        (let [x 112] (map (fn [l] (* x 0.5)) (range 3)))))",
        "(56.0 56.0 false (56.0 56.0 56.0))",
        "a boxed Any holding an Int meets the Float flavour's one-tag unbox: \
         a trap in a direct call, a silent nil per element under map",
    );
}

/// A local narrowed by `(if m …)` and passed on inside the branch, when `m`
/// is a scalar the IR carries BOXED — a runtime-specialized clone's param, a
/// record field, a `count` result. `Narrow`'s dest takes the canonical
/// (native) rep; `lower_type_asserts` compared canonical reps of the two TYPES
/// instead of the recorded reps, elided the narrow, and aliased the boxed ptr
/// into a DirectCall argument `normalize_call_args` had already passed as
/// native: "Call parameter type does not match function signature! ptr … i1".
/// The Tetris frame loop (`handoff-docs/repro-2026-09-13-tetris/`) was this
/// with `game-over`; by-value `Color` only pushed `frame` onto the dynamic
/// path. FIXED 2026-11-02: the lowering coerces on the recorded reps.
#[test]
fn a_narrowed_boxed_scalar_is_unboxed_before_a_native_param() {
    assert_survives(
        "(defn g [n b] (if b n (- 0 n))) \
         (defn f [n b] (if b (g n b) (+ 1 (g n b)))) \
         (def h (if (= 1 1) f nil)) \
         (println (list (h 5 true) (h 5 false)))",
        "(5 -4)",
        "a Bool param of an AllBoxed clone, narrowed by the if, reaches a native i1 param as a ptr",
    );
    assert_survives(
        "(deftype P [x@Int]) \
         (defn g [n] (+ n 1)) \
         (defn f [p@P] (let [c (.x p)] (if c (g c) 0))) \
         (println (f (P. 5)))",
        "6",
        "a record field (Int^boxed), narrowed by the if, reaches a native i64 param as a ptr",
    );
}
