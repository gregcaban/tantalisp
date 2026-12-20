//! Change 4 of `proposals/startup-cost.md`, "Macros: gensyms" and "one
//! treatment of `name#` everywhere in the body".
//!
//! `name#` keeps its meaning: a fresh symbol per expansion, the same symbol
//! for every `name#` in one expansion, no effect on the caller's arguments.
//! `gensym` is a new operator that makes the same kind of symbol at run time.
//!
//! No test compares against an exact generated name (`t__35`): the counter
//! is process-wide and its values are an implementation detail. Tests check
//! the shape `prefix__N`, and equality or difference between symbols.
//!
//!     cargo test --test startup_macro_gensym -- --test-threads=1

mod startup_support;
use startup_support::{is_gensym_of, minimal, Session};

const MY_OR: &str = "(defmacro my-or [a b] `(let [t# ~a] (if t# t# ~b)))";

/// The binding symbol in the printed expansion `(let [SYM …] …)`.
fn let_symbol(expansion: &str) -> String {
    let rest = expansion.strip_prefix("(let [").unwrap_or_else(|| panic!("not a let form: {expansion}"));
    rest.split(|c: char| c.is_whitespace() || c == ']').next().unwrap().to_string()
}

fn expansion_of(s: &mut Session, call: &str) -> String {
    s.run(&format!("(macroexpand '{call})"))
}

/// What the proposal introduces. Every test here fails on `feat/atoms`.
mod new_behaviour {
    use super::*;

    #[test]
    fn gensym_returns_a_symbol_named_after_its_prefix() {
        let mut s = minimal();
        let g = s.run("(gensym \"t\")");
        assert!(is_gensym_of(&g, "t"), "expected t__N, got {g}");
        s.is("(symbol? (gensym \"tmp\"))", "true");
        let g = s.run("(gensym \"long-name\")");
        assert!(is_gensym_of(&g, "long-name"), "expected long-name__N, got {g}");
    }

    #[test]
    fn every_gensym_call_returns_a_different_symbol() {
        let mut s = minimal();
        s.is("(= (gensym \"a\") (gensym \"a\"))", "false");
        s.is("(let [g (gensym \"a\")] (= g g))", "true");
        let mut seen = std::collections::HashSet::new();
        for _ in 0..50 {
            assert!(seen.insert(s.run("(gensym \"x\")")), "gensym repeated a name");
        }
    }

    #[test]
    fn gensym_is_callable_from_a_function() {
        let mut s = minimal();
        s.run("(defn fresh-pair [] (list (gensym \"p\") (gensym \"p\")))");
        s.is("(let [p (fresh-pair)] (= (first p) (first (rest p))))", "false");
        s.is("(count (map (fn [i] (gensym \"m\")) '(1 2 3)))", "3");
    }

    #[test]
    fn a_hand_written_hygienic_macro_can_use_gensym() {
        // The proposal's example.
        let mut s = minimal();
        s.run("(defmacro swap-pair [a b] (let [t (gensym \"t\")] (list 'let [t a] (list 'list b t))))");
        s.is("(swap-pair 1 2)", "(2 1)");
        let e = expansion_of(&mut s, "(swap-pair 1 2)");
        let sym = let_symbol(&e);
        assert!(is_gensym_of(&sym, "t"), "expected a t__N binding, got {e}");
        assert_eq!(e, format!("(let [{sym} 1] (list 2 {sym}))"));
        // The caller's own `t` is not captured.
        s.is("(let [t 5] (swap-pair t 9))", "(9 5)");
    }

    #[test]
    fn gensym_and_name_hash_draw_from_one_counter() {
        // "replace_gensyms draws from the same counter, so names made by
        // either route never collide": interleave both with one prefix.
        let mut s = minimal();
        s.run(MY_OR);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..25 {
            let by_operator = s.run("(gensym \"t\")");
            let e = expansion_of(&mut s, "(my-or 1 2)");
            let by_template = let_symbol(&e);
            assert!(seen.insert(by_operator.clone()), "collision on {by_operator}");
            assert!(seen.insert(by_template.clone()), "collision on {by_template}");
        }
    }

    #[test]
    fn a_name_hash_code_variable_can_be_rebound_like_any_local() {
        // Row three of the table, together with parameter shadowing: the
        // code variable t# is an ordinary local, here bound from a
        // parameter that is itself rebound.
        let mut s = minimal();
        s.run("(defmacro g [a] (let [a (first a) t# (list 'quote a)] t#))");
        s.is("(g (x y))", "x");
    }
}

/// Semantics that hold today and must survive the change. The spike keeps
/// every macro below except the first group on the substitution path, so
/// these are the tests that matter when substitution is removed.
mod guard {
    use super::*;

    // ---- position 1: a template symbol ---------------------------------

    #[test]
    fn a_template_gensym_binds_and_reads_one_symbol() {
        let mut s = minimal();
        s.run(MY_OR);
        s.is("(my-or false 7)", "7");
        s.is("(my-or 3 4)", "3");
        s.is("(my-or nil false)", "false");
        let e = expansion_of(&mut s, "(my-or 1 2)");
        let sym = let_symbol(&e);
        assert!(is_gensym_of(&sym, "t"), "expected t__N, got {e}");
        assert_eq!(e, format!("(let [{sym} 1] (if {sym} {sym} 2))"));
    }

    #[test]
    fn each_expansion_gets_a_fresh_symbol() {
        let mut s = minimal();
        s.run(MY_OR);
        let a = let_symbol(&expansion_of(&mut s, "(my-or 1 2)"));
        let b = let_symbol(&expansion_of(&mut s, "(my-or 1 2)"));
        assert_ne!(a, b, "two expansions shared a gensym");
    }

    #[test]
    fn nested_expansions_of_one_macro_use_different_symbols() {
        let mut s = minimal();
        s.run(MY_OR);
        let e = expansion_of(&mut s, "(my-or 1 (my-or 2 3))");
        let outer = let_symbol(&e);
        let inner_start = e.rfind("(let [").expect("inner let");
        let inner = let_symbol(&e[inner_start..]);
        assert_ne!(outer, inner, "nested expansions shared a gensym: {e}");
        s.is("(my-or false (my-or false 3))", "3");
        s.is("(my-or (my-or false false) 9)", "9");
        s.is("(my-or (my-or false 1) (my-or 2 3))", "1");
    }

    #[test]
    fn distinct_names_get_distinct_symbols_in_one_expansion() {
        let mut s = minimal();
        s.run("(defmacro two-syms [a b] `(let [x# ~a y# ~b] (list x# y# x#)))");
        s.is("(two-syms 1 2)", "(1 2 1)");
        let e = expansion_of(&mut s, "(two-syms 1 2)");
        let x = let_symbol(&e);
        assert!(is_gensym_of(&x, "x"), "{e}");
        let y = e.split_whitespace().nth(3).unwrap().to_string();
        assert!(is_gensym_of(&y, "y"), "expected y__N third in the binding vector: {e}");
        assert_eq!(e, format!("(let [{x} 1 {y} 2] (list {x} {y} {x}))"));
    }

    #[test]
    fn a_gensym_does_not_capture_the_callers_variable_of_the_same_stem() {
        let mut s = minimal();
        s.run(MY_OR);
        s.is("(let [t 5] (my-or false t))", "5");
        s.is("(let [t 5] (my-or t 0))", "5");
        s.run("(defmacro wrap [x] `(let [t# 10] ~x))");
        s.is("(let [t 1] (wrap t))", "1");
    }

    #[test]
    fn a_gensym_shared_across_a_multi_binding_template() {
        let mut s = minimal();
        s.run(
            "(defmacro sum3 [a b c] \
               `(let [x# ~a y# (+ x# ~b) z# (+ y# ~c)] (list x# y# z#)))",
        );
        s.is("(sum3 1 2 3)", "(1 3 6)");
    }

    #[test]
    fn a_recursive_macro_gets_a_fresh_symbol_at_every_level() {
        let mut s = minimal();
        s.run(
            "(defmacro my-or* [& forms] \
               (if (empty? forms) nil \
                 (if (empty? (rest forms)) (first forms) \
                   `(let [v# ~(first forms)] (if v# v# (my-or* ~@(rest forms)))))))",
        );
        s.is("(my-or* nil false nil 4)", "4");
        s.is("(my-or* nil false nil)", "nil");
        // A caller's variable named `v` reaches the innermost level intact.
        s.is("(let [v 9] (my-or* nil false v))", "9");
    }

    // ---- position 2: inside a collection the template quotes whole ------

    #[test]
    fn a_gensym_inside_a_quoted_list_in_a_template() {
        let mut s = minimal();
        s.run("(defmacro gq [v] `(quote (a# a# ~v)))");
        s.run("(def r (gq 1))");
        s.is("(count r)", "3");
        s.is("(= (first r) (first (rest r)))", "true");
        s.is("(symbol? (first r))", "true");
        s.is("(nth r 2)", "1");
        let first = s.run("(first r)");
        assert!(is_gensym_of(&first, "a"), "expected a__N, got {first}");
    }

    #[test]
    fn a_gensym_inside_a_template_vector() {
        let mut s = minimal();
        s.run("(defmacro gvec [v] `[(quote v#) (quote v#) ~v])");
        s.run("(def r (gvec 7))");
        s.is("(= (nth r 0) (nth r 1))", "true");
        s.is("(nth r 2)", "7");
        let first = s.run("(nth r 0)");
        assert!(is_gensym_of(&first, "v"), "expected v__N, got {first}");
    }

    #[test]
    fn a_gensym_inside_a_quoted_map_value() {
        let mut s = minimal();
        s.run("(defmacro gmap [v] `(quote {:tmp m# :again m#}))");
        s.run("(def r (gmap 1))");
        s.is("(= (get r :tmp) (get r :again))", "true");
        s.is("(symbol? (get r :tmp))", "true");
        let sym = s.run("(get r :tmp)");
        assert!(is_gensym_of(&sym, "m"), "expected m__N, got {sym}");
    }

    #[test]
    fn a_collection_gensym_is_the_same_symbol_as_the_template_one() {
        // One name# in two template positions: as a binding symbol and
        // buried in a quoted datum. They must be one symbol.
        let mut s = minimal();
        s.run("(defmacro both [v] `(list (quote r#) (first (quote (r# x)))))");
        s.run("(def r (both 1))");
        s.is("(= (first r) (first (rest r)))", "true");
    }

    #[test]
    fn a_nested_quote_in_a_template_keeps_the_gensym_as_data() {
        let mut s = minimal();
        s.run("(defmacro nested-q [v] `(let [r# ~v] (list r# '(r# was))))");
        s.run("(def out (nested-q 5))");
        s.is("(first out)", "5");
        let inner = s.run("(first (first (rest out)))");
        assert!(is_gensym_of(&inner, "r"), "expected r__N, got {inner}");
    }

    #[test]
    fn collection_gensyms_are_fresh_per_expansion() {
        let mut s = minimal();
        s.run("(defmacro gq [] `(quote (a#)))");
        s.is("(= (first (gq)) (first (gq)))", "false");
    }

    // ---- position 3: a variable in the macro's own code -----------------

    #[test]
    fn a_name_hash_variable_in_the_macros_own_code() {
        let mut s = minimal();
        s.run("(defmacro g2 [a] (let [t# (first a)] (list 'quote t#)))");
        s.is("(g2 (x y))", "x");
        s.run("(defmacro g2b [a] (let [n# (count a) m# (+ n# 1)] (* n# m#)))");
        s.is("(g2b (x y z))", "12");
    }

    #[test]
    fn one_name_used_as_a_code_variable_and_as_a_template_symbol() {
        // "the two are different things … and they are kept apart".
        let mut s = minimal();
        s.run("(defmacro g3 [a] (let [t# (first a)] `(let [t# ~t#] (+ t# 1))))");
        s.is("(g3 (41 0))", "42");
        let e = expansion_of(&mut s, "(g3 (41 0))");
        let sym = let_symbol(&e);
        assert!(is_gensym_of(&sym, "t"), "the output symbol is a gensym: {e}");
        assert_eq!(e, format!("(let [{sym} 41] (+ {sym} 1))"));
    }

    #[test]
    fn a_code_variable_does_not_capture_the_callers_argument() {
        let mut s = minimal();
        s.run("(defmacro g4 [a] (let [t# 100] `(+ ~a ~t#)))");
        s.is("(let [t 1] (g4 t))", "101");
    }

    // ---- quoted gensyms handed to expansion-time helpers ----------------

    #[test]
    fn a_quoted_gensym_passed_to_a_helper_is_the_template_symbol() {
        // The pattern prelude's some->, cond->, doto, case and condp use:
        // `'v#` goes to a helper function at expansion time and must come
        // out as the same symbol the template binds.
        let mut s = minimal();
        s.run("(defn call-on [sym f] (list f sym))");
        s.run("(defmacro through [x f] `(let [v# ~x] ~(call-on 'v# f)))");
        s.is("(through 4 inc)", "5");
        let e = expansion_of(&mut s, "(through 4 inc)");
        let sym = let_symbol(&e);
        assert_eq!(e, format!("(let [{sym} 4] (inc {sym}))"));
        // A caller's `v` is not captured.
        s.is("(let [v 10] (through v inc))", "11");
    }

    #[test]
    fn a_quoted_gensym_passed_through_a_recursive_helper() {
        let mut s = minimal();
        s.run(
            "(defn eq-tests [sym vals] \
               (if (empty? vals) '() \
                 (cons (list '= sym (first vals)) (eq-tests sym (rest vals)))))",
        );
        s.run("(defmacro one-of [x & vals] `(let [v# ~x] (list ~@(eq-tests 'v# vals))))");
        s.is("(one-of 2 1 2 3)", "(false true false)");
        s.is("(let [v 3] (one-of v 1 2 3))", "(false false true)");
    }

    // ---- across the session ----------------------------------------------

    #[test]
    fn gensyms_stay_unique_across_many_expansions() {
        let mut s = minimal();
        s.run(MY_OR);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..60 {
            let e = expansion_of(&mut s, "(my-or 1 2)");
            assert!(seen.insert(let_symbol(&e)), "a gensym was reused: {e}");
        }
    }

    #[test]
    fn gensyms_from_different_macros_do_not_collide() {
        let mut s = minimal();
        s.run(MY_OR);
        s.run("(defmacro my-and [a b] `(let [t# ~a] (if t# ~b t#)))");
        let a = let_symbol(&expansion_of(&mut s, "(my-or 1 2)"));
        let b = let_symbol(&expansion_of(&mut s, "(my-and 1 2)"));
        assert_ne!(a, b);
        s.is("(my-or (my-and 1 false) (my-and 2 3))", "3");
        s.is("(my-and (my-or false 1) (my-or false false))", "false");
    }

    #[test]
    fn a_redefined_macro_still_gets_fresh_gensyms() {
        let mut s = minimal();
        s.run(MY_OR);
        let a = let_symbol(&expansion_of(&mut s, "(my-or 1 2)"));
        s.run("(defmacro my-or [a b] `(let [t# ~a] (if t# t# (do ~b))))");
        let b = let_symbol(&expansion_of(&mut s, "(my-or 1 2)"));
        assert_ne!(a, b);
        s.is("(let [t 5] (my-or false t))", "5");
    }
}
