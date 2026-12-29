//! End-to-end tests for the expanded core library (proposals/core-stdlib.md).
//!
//! Organised by the plan's phases: L1 control flow, L2 numerics/predicates,
//! L3 combinators, L4 the sequence library, L5 maps. Each test drives the
//! real prelude through `Tantalisp::eval`, so a broken prelude form fails
//! here rather than silently at REPL startup.
//!
//! Run with:
//!     cargo test --test core_stdlib -- --test-threads=1

use tantalisp::Tantalisp;

fn t() -> Tantalisp<'static> {
    Tantalisp::new(false, false, false).expect("init with prelude")
}

/// Evaluate each `(source, expected)` pair in ONE session, in order.
fn evals(cases: &[(&str, &str)]) {
    let mut ts = t();
    for (src, expected) in cases {
        let got = ts
            .eval(src)
            .unwrap_or_else(|e| panic!("evaluating `{src}` failed: {e}"));
        assert_eq!(&got, expected, "evaluating `{src}`");
    }
}

// ---------------------------------------------------------------------------
// L1 — logic and control flow
// ---------------------------------------------------------------------------

#[test]
fn logic_and_or_not() {
    evals(&[
        // `and`/`or` yield VALUES, not booleans — Clojure semantics.
        ("(and 1 2 3)", "3"),
        ("(and 1 false 3)", "false"),
        ("(and)", "true"),
        ("(or nil 2)", "2"),
        ("(or false nil)", "nil"),
        ("(or)", "nil"),
        ("(not nil)", "true"),
        ("(not 1)", "false"),
    ]);
}

#[test]
fn logic_short_circuits() {
    // If `and` evaluated its tail, the undefined call would blow up.
    let mut ts = t();
    ts.eval("(def hits 0)").unwrap();
    assert_eq!(ts.eval("(and false (undefined-fn 1))").unwrap(), "false");
    assert_eq!(ts.eval("(or 7 (undefined-fn 1))").unwrap(), "7");
}

#[test]
fn cond_and_friends() {
    evals(&[
        ("(cond false 1 :else 2)", "2"),
        ("(cond)", "nil"),
        ("(cond true :a true :b)", ":a"),
        ("(if-not false :a :b)", ":a"),
        ("(when-not false :y)", ":y"),
        ("(when-not true :y)", "nil"),
    ]);
}

#[test]
fn binding_conditionals() {
    evals(&[
        ("(if-let [x 5] (* x 2) :none)", "10"),
        ("(if-let [x nil] (* x 2) :none)", ":none"),
        ("(when-let [x 3] (+ x 1))", "4"),
        ("(when-let [x nil] 1)", "nil"),
        // if-some tests nil-ness, so `false` takes the THEN branch
        ("(if-some [x false] :got :none)", ":got"),
        ("(if-some [x nil] :got :none)", ":none"),
        ("(when-first [x [1 2]] (* x 10))", "10"),
    ]);
}

#[test]
fn threading_macros() {
    evals(&[
        ("(-> 5 (* 2) (+ 1))", "11"),
        ("(-> 5 inc)", "6"),
        ("(->> 5 (- 20))", "15"),
        ("(some-> 5 (+ 1))", "6"),
        ("(some-> nil (+ 1))", "nil"),
        ("(as-> 5 v (* v 2) (+ v 1))", "11"),
        ("(cond-> 5 true (+ 1) false (* 100))", "6"),
        ("(cond->> 5 true (- 20))", "15"),
    ]);
}

#[test]
fn case_and_condp() {
    evals(&[
        ("(case 2 1 :one 2 :two :other)", ":two"),
        ("(case 9 1 :one :other)", ":other"),
        ("(case :k :k :hit :miss)", ":hit"),
        ("(condp = 3 1 :one 3 :three :other)", ":three"),
        ("(condp = 9 1 :one :other)", ":other"),
    ]);
}

#[test]
fn definition_macros() {
    evals(&[
        ("(comment (this is ignored))", "nil"),
        ("(do (declare fwd) fwd)", "nil"),
        ("(do (defn- p [x] (* x 2)) (p 4))", "8"),
    ]);
}

// ---------------------------------------------------------------------------
// L2 — numerics and predicates
// ---------------------------------------------------------------------------

#[test]
fn arithmetic_helpers() {
    evals(&[
        ("(inc 1)", "2"),
        ("(dec 5)", "4"),
        ("(abs -3)", "3"),
        ("(abs 3)", "3"),
        ("(max 1 5 3)", "5"),
        ("(min 4 2 9)", "2"),
        ("(max 1 2)", "2"),
        // quot truncates; rem takes the sign of the DIVIDEND (Clojure)
        ("(quot 7 2)", "3"),
        ("(rem 7 2)", "1"),
        ("(rem -7 2)", "-1"),
    ]);
}

/// `quot` is the regression test for the `core/` empty-symbol bug: a macro
/// expansion (which is what `defn` is) that hands back the bare `/` symbol
/// used to split into ("", "") and intern as an empty-named symbol, so the
/// division resolved to an undefined variable.
#[test]
fn division_survives_macro_expansion() {
    evals(&[
        ("(do (defn d [a b] (/ a b)) (d 7 2))", "3"),
        ("(quot 9 4)", "2"),
    ]);
}

#[test]
fn numeric_predicates() {
    evals(&[
        ("(zero? 0)", "true"),
        ("(zero? 1)", "false"),
        ("(pos? 1)", "true"),
        ("(neg? -1)", "true"),
        ("(even? 4)", "true"),
        ("(odd? 3)", "true"),
        ("(even? 3)", "false"),
    ]);
}

#[test]
fn comparison_helpers() {
    evals(&[
        ("(compare 1 2)", "-1"),
        ("(compare 2 1)", "1"),
        ("(compare 2 2)", "0"),
        // `=` is type-strict, `==` coerces across the numeric tower
        ("(= 2 2.0)", "false"),
        ("(== 2 2.0)", "true"),
        ("(not= 1 2)", "true"),
        ("(min-key abs -3 2)", "2"),
        ("(max-key abs -3 2)", "-3"),
    ]);
}

#[test]
fn value_predicates() {
    evals(&[
        ("(boolean 5)", "true"),
        ("(boolean nil)", "false"),
        ("(some? nil)", "false"),
        ("(some? 1)", "true"),
        ("(true? true)", "true"),
        ("(false? false)", "true"),
        ("(pos-int? 3)", "true"),
        ("(pos-int? -3)", "false"),
        ("(nat-int? 0)", "true"),
        ("(integer? 1)", "true"),
        ("(double? 1.5)", "true"),
    ]);
}

#[test]
fn collection_predicates() {
    evals(&[
        ("(coll? [1])", "true"),
        ("(coll? 1)", "false"),
        ("(sequential? '(1))", "true"),
        ("(sequential? {})", "false"),
        ("(associative? {})", "true"),
        // written with satisfies?, so they follow the protocol registry
        ("(seqable? [1])", "true"),
        ("(counted? [1])", "true"),
    ]);
}

// ---------------------------------------------------------------------------
// L3 — function combinators
// ---------------------------------------------------------------------------

#[test]
fn combinators() {
    evals(&[
        ("(identity 7)", "7"),
        ("((constantly 3) 99)", "3"),
        ("((comp inc inc) 1)", "3"),
        ("((complement zero?) 1)", "true"),
        ("((partial + 10) 5)", "15"),
        // NOT `(partial + 10 20)`: `+` as a VALUE is a binary eta wrapper, so the
        // third argument would be silently dropped (core-stdlib.md §7).
        ("(do (defn add3 [a b c] (+ a b c)) ((partial add3 10 20) 5))", "35"),
        ("((fnil inc 0) nil)", "1"),
        ("((fnil inc 0) 5)", "6"),
        ("((juxt inc dec) 5)", "[6 4]"),
        ("((every-pred pos? even?) 4)", "true"),
        ("((every-pred pos? even?) 3)", "false"),
        ("((some-fn neg? even?) 4)", "true"),
    ]);
}

// ---------------------------------------------------------------------------
// L4 — the sequence library
// ---------------------------------------------------------------------------

#[test]
fn seq_accessors() {
    evals(&[
        ("(second [1 2 3])", "2"),
        ("(last [1 2 3])", "3"),
        ("(butlast [1 2 3])", "(1 2)"),
        ("(ffirst [[1 2] [3]])", "1"),
        // `rest` PRESERVES the container, so a vector's nnext is a vector
        ("(nnext [1 2 3])", "[3]"),
        ("(last [])", "nil"),
    ]);
}

#[test]
fn empty_and_into_preserve_the_collection_kind() {
    evals(&[
        ("(empty [1 2])", "[]"),
        ("(empty {:a 1})", "{}"),
        ("(empty #{1})", "#{}"),
        // '() IS nil in Tantalisp — nil-punning (core-stdlib.md §7)
        ("(empty '(1))", "()"),   // an empty LIST, not nil
        ("(not-empty [])", "nil"),
        ("(not-empty [1])", "[1]"),
        ("(into [] '(1 2))", "[1 2]"),
        ("(into '() [1 2])", "(2 1)"),
        // Sets have no display order — it falls out of the hash, and both
        // #{1 2} and #{2 1} occur across runs. Assert the CONTENT.
        ("(count (into #{} [1 1 2]))", "2"),
        ("(contains? (into #{} [1 1 2]) 1)", "true"),
        ("(contains? (into #{} [1 1 2]) 3)", "false"),
        ("(count (set [1 2 2]))", "2"),
        ("(vector 1 2 3)", "[1 2 3]"),
    ]);
}

#[test]
fn map_filter_variants() {
    evals(&[
        ("(remove even? [1 2 3 4])", "(1 3)"),
        ("(keep (fn [x] (if (even? x) x nil)) [1 2 3 4])", "(2 4)"),
        ("(mapv inc [1 2])", "[2 3]"),
        ("(filterv even? [1 2 3 4])", "[2 4]"),
        ("(map-indexed (fn [i x] [i x]) [:a :b])", "([0 :a] [1 :b])"),
        ("(mapcat (fn [x] (list x x)) [1 2])", "(1 1 2 2)"),
    ]);
}

#[test]
fn slicing() {
    evals(&[
        ("(take-while (fn [x] (< x 3)) [1 2 3 1])", "(1 2)"),
        ("(drop-while (fn [x] (< x 3)) [1 2 3 1])", "(3 1)"),
        ("(take-last 2 [1 2 3 4])", "(3 4)"),
        ("(drop-last 1 [1 2 3])", "(1 2)"),
        ("(take-nth 2 [1 2 3 4 5])", "(1 3 5)"),
        ("(split-at 2 [1 2 3])", "[(1 2) (3)]"),
        ("(split-with even? [2 4 5])", "[(2 4) (5)]"),
        ("(nthrest [1 2 3] 1)", "(2 3)"),
    ]);
}

/// take/drop stop on a NON-POSITIVE count rather than walking the whole
/// sequence — take-last/drop-last compute `(count - n)`, which goes negative
/// exactly when n exceeds the length.
#[test]
fn slicing_past_the_end() {
    evals(&[
        ("(take-last 9 [1 2 3])", "(1 2 3)"),
        ("(drop-last 9 [1 2 3])", "()"),
        ("(take -1 [1 2 3])", "()"),
        ("(drop -1 [1 2 3])", "(1 2 3)"),
        ("(take 0 [1 2 3])", "()"),
        ("(drop 9 [1 2 3])", "()"),
    ]);
}

#[test]
fn partitioning() {
    evals(&[
        ("(partition 2 [1 2 3 4 5])", "((1 2) (3 4))"),
        ("(partition 2 1 [1 2 3])", "((1 2) (2 3))"),
        ("(partition-all 2 [1 2 3])", "((1 2) (3))"),
        ("(partition-by even? [1 3 2 4 5])", "((1 3) (2 4) (5))"),
        ("(interpose 0 [1 2 3])", "(1 0 2 0 3)"),
        ("(interleave [1 2] [:a :b])", "(1 :a 2 :b)"),
    ]);
}

#[test]
fn distinctness_and_flattening() {
    evals(&[
        ("(distinct [1 2 1 3])", "(1 2 3)"),
        ("(distinct? [1 2])", "true"),
        ("(distinct? [1 1])", "false"),
        ("(dedupe [1 1 2 2 1])", "(1 2 1)"),
        ("(flatten [1 [2 [3]]])", "(1 2 3)"),
    ]);
}

#[test]
fn grouping() {
    evals(&[
        ("(get (frequencies [:a :b :a]) :a)", "2"),
        ("(get (group-by even? [1 2 3 4]) true)", "(2 4)"),
        ("(get (group-by even? [1 2 3 4]) false)", "(1 3)"),
    ]);
}

#[test]
fn sorting() {
    evals(&[
        ("(sort [3 1 2])", "(1 2 3)"),
        ("(sort (list 5 3 9 1 4))", "(1 3 4 5 9)"),
        ("(sort [])", "()"),
        ("(sort [1])", "(1)"),
        ("(sort-by (fn [x] (- 0 x)) [1 3 2])", "(3 2 1)"),
        ("(sort-with > [1 3 2])", "(3 2 1)"),
    ]);
}

#[test]
fn quantifiers() {
    evals(&[
        // `some` returns the first truthy (pred x) RESULT, not the element
        ("(some even? [1 3 4])", "true"),
        ("(some even? [1 3])", "nil"),
        ("(every? even? [2 4])", "true"),
        ("(every? even? [2 3])", "false"),
        ("(not-any? even? [1 3])", "true"),
        ("(not-every? even? [2 3])", "true"),
    ]);
}

#[test]
fn bounded_generators() {
    evals(&[
        ("(repeat-n 3 :x)", "(:x :x :x)"),
        ("(take 2 (repeat :x))", "(:x :x)"),
        ("(repeatedly-n 3 (fn [] 1))", "(1 1 1)"),
        ("(take 2 (repeatedly (fn [] 1)))", "(1 1)"),
        ("(take 4 (iterate inc 0))", "(0 1 2 3)"),
        ("(take 5 (cycle [1 2]))", "(1 2 1 2 1)"),
        ("(range 2 5)", "(2 3 4)"),
        ("(range 0 10 3)", "(0 3 6 9)"),
        ("(range-from 2 5)", "(2 3 4)"),
        ("(range-step 0 10 3)", "(0 3 6 9)"),
        ("(range-step 5 0 -2)", "(5 3 1)"),
    ]);
}

#[test]
fn concat_and_mapcat_take_any_seqable_collection() {
    evals(&[
        ("(mapcat (fn [x] #{x}) (list 1 2))", "(1 2)"),
        ("(count (mapcat (fn [x] \"ab\") (list 1 2)))", "4"),
        ("(mapcat (fn [x] {x x}) (list 1 2))", "([1 1] [2 2])"),
        ("(count (concat \"ab\" (list 1) #{2} {:k 3}))", "5"),
        ("(first (concat \"ab\" (list 1)))", "\\a"),
        ("(concat (seq [1 2]) (rest \"xab\") (list))", "(1 2 \\a \\b)"),
        ("(list? (concat \"ab\" #{1}))", "true"),
        // lazy when any argument is, whatever the others are
        ("(count (take 4 (concat \"ab\" (range))))", "4"),
        ("(count (take 3 (mapcat (fn [x] (if (= x 0) #{:s} (range))) (list 0 1))))", "3"),
    ]);
}

#[test]
fn seq_sequential_and_coll_answer_as_in_clojure() {
    evals(&[
        // a seq: a list, and anything that implements Seq as a record
        ("(seq? (list 1))", "true"),
        ("(seq? (range 3))", "true"),
        ("(seq? (map inc (range 3)))", "true"),
        ("(seq? (seq [1 2]))", "true"),
        ("(seq? (seq \"ab\"))", "true"),
        ("(seq? (cons 1 [2]))", "true"),
        ("(seq? (lazy-seq (list 1)))", "true"),
        // a collection that has a seq is not one
        ("(seq? [1])", "false"),
        ("(seq? \"ab\")", "false"),
        ("(seq? {:a 1})", "false"),
        ("(seq? #{1})", "false"),
        ("(seq? nil)", "false"),
        ("(seq? 5)", "false"),
        ("(sequential? [1])", "true"),
        ("(sequential? (range 3))", "true"),
        ("(sequential? (filter even? (range 3)))", "true"),
        ("(sequential? {:a 1})", "false"),
        ("(sequential? \"ab\")", "false"),
        ("(coll? (range 3))", "true"),
        ("(coll? (lazy-seq nil))", "true"),
        ("(coll? {:a 1})", "true"),
        ("(coll? #{1})", "true"),
        ("(coll? \"ab\")", "false"),
        ("(coll? 5)", "false"),
        ("(coll? nil)", "false"),
        // a record that is not a sequence is none of them
        ("(do (deftype Plain [a]) (list (seq? (Plain. 1)) (coll? (Plain. 1))))", "(false false)"),
    ]);
}

#[test]
fn folds_and_traversal() {
    evals(&[
        ("(reductions + 0 [1 2 3])", "(0 1 3 6)"),
        ("(run! (fn [x] nil) [1 2])", "nil"),
        ("(doall [1 2])", "[1 2]"),
        ("(dorun [1 2])", "nil"),
        ("(doseq [x [1 2]] x)", "nil"),
        ("(dotimes [i 2] i)", "nil"),
    ]);
}

#[test]
fn seq_miscellany() {
    evals(&[
        ("(replace {1 :one} [1 2])", "(:one 2)"),
        ("(subvec [1 2 3 4] 1 3)", "[2 3]"),
        ("(list* 1 [2 3])", "(1 2 3)"),
        ("(list* 1 2 (list 3))", "(1 2 3)"),
        ("(zipmap [:a] [1])", "{:a 1}"),
        (
            "(tree-seq (fn [x] (vector? x)) (fn [x] (seq x)) [1 [2 3]])",
            "([1 [2 3]] 1 [2 3] 2 3)",
        ),
    ]);
}

/// The seq library is protocol-driven, so it must accept anything Seqable —
/// including a String (which is `Seqable Char` since SP2) and a Map.
#[test]
fn seq_library_is_polymorphic_over_seqable() {
    evals(&[
        ("(count \"hello\")", "5"),
        ("(take 2 \"hello\")", "(\\h \\e)"),
        // NB the lambda: only binary arithmetic primops are eta-expanded, so a
        // bare `char?` in function position is an undefined variable.
        ("(every? (fn [c] (char? c)) \"abc\")", "true"),
        ("(reverse \"abc\")", "(\\c \\b \\a)"),
        ("(count (map key {:a 1}))", "1"),
        ("(distinct \"aabbc\")", "(\\a \\b \\c)"),
    ]);
}

// ---------------------------------------------------------------------------
// L5 — maps and associative access
// ---------------------------------------------------------------------------

#[test]
fn nested_access() {
    evals(&[
        ("(get-in {:a {:b 1}} [:a :b])", "1"),
        // the MISS case is the regression test for Get's `(? V)` result type
        ("(get-in {:a 1} [:x])", "nil"),
        ("(get-in {:a {:b 1}} [:a :zz])", "nil"),
        ("(assoc-in {} [:x] 1)", "{:x 1}"),
        ("(assoc-in {:a {:b 1}} [:a :b] 9)", "{:a {:b 9}}"),
        ("(update {:a 1} :a inc)", "{:a 2}"),
        ("(update-in {:a {:b 1}} [:a :b] inc)", "{:a {:b 2}}"),
    ]);
}

#[test]
fn map_transforms() {
    evals(&[
        ("(update-vals {:a 1} inc)", "{:a 2}"),
        ("(update-keys {:a 1} (fn [k] :z))", "{:z 1}"),
        ("(get (select-keys {:a 1 :b 2 :c 3} [:a :c]) :c)", "3"),
        ("(contains? (select-keys {:a 1 :b 2} [:a]) :b)", "false"),
        ("(get (merge-with + {:a 1} {:a 10 :c 3}) :a)", "11"),
        ("(get (merge-with + {:a 1} {:a 10 :c 3}) :c)", "3"),
    ]);
}

#[test]
fn map_entries() {
    evals(&[
        ("(key [:a 1])", ":a"),
        ("(val [:a 1])", "1"),
        ("(map-entry? [:a 1])", "true"),
        ("(map-entry? [:a])", "false"),
        ("(find {:a 1} :a)", "[:a 1]"),
        ("(find {:a 1} :z)", "nil"),
        ("(reduce-kv (fn [acc k v] (+ acc v)) 0 {:a 1 :b 2})", "3"),
    ]);
}

#[test]
fn set_relations() {
    evals(&[
        ("(subset? #{1} #{1 2})", "true"),
        ("(subset? #{3} #{1 2})", "false"),
        ("(superset? #{1 2} #{1})", "true"),
    ]);
}

// ---------------------------------------------------------------------------
// Composition — the library used the way it is meant to be
// ---------------------------------------------------------------------------

#[test]
fn pipelines_compose() {
    evals(&[
        // sum of squares of the odd numbers below 10
        ("(->> (range 10) (filter odd?) (map (fn [x] (* x x))) (reduce + 0))", "165"),
        ("(->> [3 1 2] sort reverse (into []))", "[3 2 1]"),
        ("(count (distinct (mapcat (fn [x] (list x x)) (range 5))))", "5"),
        ("(get (frequencies (map even? (range 6))) true)", "3"),
    ]);
}

/// The old Tantalisp spellings stay working — the benchmark suite and
/// codegen_test.rs depend on them (core-stdlib.md §7).
#[test]
fn legacy_aliases_still_work() {
    evals(&[
        ("(length (list 1 2 3))", "3"),
        ("(sum (list 1 2 3 4))", "10"),
        ("(any (fn [x] (> x 3)) (list 1 2 3 4 5))", "true"),
        ("(all (fn [x] (> x 0)) (list 1 2 3))", "true"),
        ("(append (list 1 2) (list 3))", "(1 2 3)"),
        ("(reverse (list 1 2 3))", "(3 2 1)"),
    ]);
}

#[test]
fn a_sequence_prints_its_elements_as_a_list_prints_them() {
    evals(&[
        ("(str (list \\a nil \"s\" 1))", "(\\a nil s 1)"),
        ("(str (cons \\a (seq \"bc\")))", "(\\a \\b \\c)"),
        ("(str (map identity (lazy (list \\a nil \"s\" 1))))", "(\\a nil s 1)"),
        ("(str (seq [\\a nil \"s\" 1]))", "(\\a nil s 1)"),
        ("(str (cons nil (seq \"b\")))", "(nil \\b)"),
        ("(str (take 2 (map (fn [c] (list c)) (seq \"ab\"))))", "((\\a) (\\b))"),
    ]);
}
