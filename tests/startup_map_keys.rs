//! Step 5 of the order of work in `proposals/startup-cost.md`: a value that
//! cannot be a map key or set element is an error, not a silent loss.
//!
//! Today `{[1 2] 3}` answers `{}` and a macro handed `{(f x) 1 :k 2}`
//! receives `{:k 2}`. The proposal makes every write path trap, makes
//! `sexpr_to_lisp_val` refuse such a map or set form as a macro argument,
//! and leaves lookups answering a miss.
//!
//! A runtime map can be keyed by Int, Bool, Char, String or Keyword.
//!
//!     cargo test --test startup_map_keys -- --test-threads=1

mod startup_support;
use startup_support::minimal;

const SHOW: &str = "(defmacro show [x] `(quote ~x))";

/// What the proposal introduces. Every test here fails on `feat/atoms`.
mod new_behaviour {
    use super::*;

    // ---- write paths trap -------------------------------------------------

    #[test]
    fn a_map_literal_with_a_collection_key_is_an_error() {
        let mut s = minimal();
        s.err_has("{[1 2] 3}", &["map", "Vector", "key"]);
        s.err_has("{'(1 2) 3}", &["map", "List", "key"]);
        s.err_has("{{:a 1} 3}", &["key"]);
        s.err_has("{#{1} 3}", &["key"]);
        s.alive();
    }

    #[test]
    fn a_set_literal_with_a_collection_element_is_an_error() {
        let mut s = minimal();
        s.err_has("#{[1] 2}", &["set", "Vector", "element"]);
        s.err_has("#{'(1) 2}", &["set", "List", "element"]);
        s.alive();
    }

    #[test]
    fn assoc_with_a_key_that_cannot_be_held_is_an_error() {
        let mut s = minimal();
        s.err_has("(assoc {} [1] 2)", &["assoc", "Vector", "key"]);
        s.err_has("(assoc {:a 1} '(1) 2)", &["assoc", "List", "key"]);
        s.alive();
    }

    #[test]
    fn conj_with_an_element_that_cannot_be_held_is_an_error() {
        let mut s = minimal();
        s.err_has("(conj #{} [1])", &["conj", "Vector", "element"]);
        s.err_has("(conj #{1} '(2))", &["conj", "List", "element"]);
        s.err_has("(conj {:a 1} [[1 2] 3])", &["conj", "Vector", "key"]);
        s.alive();
    }

    #[test]
    fn the_constructor_functions_trap_too() {
        let mut s = minimal();
        s.err_has("(hash-map [1] 2)", &["Vector", "key"]);
        s.err_has("(hash-set [1] 2)", &["Vector", "element"]);
        s.alive();
    }

    #[test]
    fn a_float_or_nil_key_is_an_error() {
        // Not in the MapKey list (Int, Bool, Char, String, Keyword). Today
        // both are dropped silently. Clojure accepts both: see the test
        // plan, open question Q5.
        let mut s = minimal();
        s.err_has("{1.5 2}", &["Float", "key"]);
        s.err_has("(assoc {} 1.5 2)", &["Float", "key"]);
        s.err_has("#{1.5}", &["Float", "element"]);
        s.err_has("{nil 1}", &["Nil", "key"]);
        s.err_has("(assoc {} nil 1)", &["Nil", "key"]);
        s.alive();
    }

    #[test]
    fn the_error_names_the_operation_the_type_and_the_role() {
        let mut s = minimal();
        assert_eq!(s.err("{[1 2] 3}"), "map: a Vector cannot be a map key");
        assert_eq!(s.err("#{'(1) 2}"), "set: a List cannot be a set element");
        assert_eq!(s.err("(assoc {} 1.5 2)"), "assoc: a Float cannot be a map key");
        assert_eq!(s.err("(conj #{} [1])"), "conj: a Vector cannot be a set element");
        s.run(SHOW);
        assert_eq!(s.err("(show {a 1})"), "macro show: a Symbol cannot be a map key: a");
        assert_eq!(s.err("(show #{[1 2] 3})"), "macro show: a Vector cannot be a set element: [1 2]");
        assert_eq!(s.err("(show {:outer {(f x) 1}})"), "macro show: a List cannot be a map key: (f x)");
    }

    #[test]
    fn a_gensym_as_a_set_element_or_a_map_key_in_a_template_is_an_error() {
        // A symbol cannot be a set element or a map key yet, so such a
        // template cannot be built. As a map value it is fine.
        let mut s = minimal();
        s.run("(defmacro in-set [] `#{t# 1})");
        s.err_has("(in-set)", &["in-set", "Symbol", "set element"]);
        s.run("(defmacro as-key [] `{t# 1})");
        s.err_has("(as-key)", &["as-key", "Symbol", "map key"]);
        s.run("(defmacro as-value [] `(quote {:k t#}))");
        s.is("(symbol? (get (as-value) :k))", "true");
        s.alive();
    }

    #[test]
    fn a_symbol_key_or_element_is_an_error() {
        // A symbol used to be stored as the string of its name, so 'a and
        // "a" were one key and the symbol came back as a string.
        let mut s = minimal();
        s.err_has("{'a 1}", &["map", "Symbol", "key"]);
        s.err_has("(assoc {} 'a 1)", &["assoc", "Symbol", "key"]);
        s.err_has("#{'a}", &["set", "Symbol", "element"]);
        s.err_has("(conj #{} 'a)", &["conj", "Symbol", "element"]);
        s.err_has("(conj {} ['a 1])", &["conj", "Symbol", "key"]);
        s.is("(get {:k 'a} :k)", "a");
        s.alive();
    }

    #[test]
    fn a_key_computed_at_run_time_traps_inside_a_function() {
        // The check is in the runtime, not only on literals.
        let mut s = minimal();
        s.run("(defn put [m k] (assoc m k 1))");
        s.is("(get (put {} :a) :a)", "1");
        s.err_has("(put {} [1 2])", &["Vector", "key"]);
        s.is("(get (put {} \"s\") \"s\")", "1");
        s.run("(defn add [st x] (conj st x))");
        s.err_has("(add #{} (list 1))", &["List", "element"]);
        s.is("(contains? (add #{} 1) 1)", "true");
        s.alive();
    }

    #[test]
    fn a_trap_leaves_the_existing_collection_intact() {
        let mut s = minimal();
        s.run("(def m {:a 1 :b 2})");
        s.err("(assoc m [1] 3)");
        s.is("(count m)", "2");
        s.is("(get m :b)", "2");
        s.run("(def st #{1 2 3})");
        s.err("(conj st [9])");
        s.is("(count st)", "3");
        // Repeated traps do not corrupt the heap.
        for _ in 0..30 {
            s.err("(assoc m [1] 3)");
            s.err("(conj st [9])");
        }
        s.is("(get m :a)", "1");
        s.is("(contains? st 3)", "true");
    }

    // ---- macro arguments ----------------------------------------------------

    #[test]
    fn a_map_argument_with_a_symbol_key_is_an_error_naming_macro_and_key() {
        // Today the symbol key comes back as the string "a".
        let mut s = minimal();
        s.run(SHOW);
        s.err_has("(show {a 1})", &["show", "a"]);
        s.alive();
        s.is("(show {:a 1})", "{:a 1}");
    }

    #[test]
    fn a_map_argument_with_a_list_key_is_an_error_naming_the_macro() {
        // Today the entry is dropped: the macro receives {:k 2}.
        let mut s = minimal();
        s.run(SHOW);
        s.err_has("(show {(f x) 1 :k 2})", &["show"]);
        s.alive();
    }

    #[test]
    fn a_set_argument_with_a_collection_element_is_an_error_naming_the_macro() {
        let mut s = minimal();
        s.run(SHOW);
        s.err_has("(show #{[1 2] 3})", &["show"]);
        s.err_has("(show #{a b})", &["show"]);
        s.alive();
    }

    #[test]
    fn a_bad_key_nested_inside_a_macro_argument_is_an_error() {
        let mut s = minimal();
        s.run(SHOW);
        s.err_has("(show [{a 1}])", &["show"]);
        s.err_has("(show (f {[1 2] 3}))", &["show"]);
        s.err_has("(show {:outer {inner 1}})", &["show"]);
        s.alive();
    }

    #[test]
    fn a_type_form_map_is_not_silently_rewritten_for_a_macro() {
        // "A macro that receives a type form such as {String Int} … gets
        // the wrong form." It must be an error, not {"String" Int}.
        let mut s = minimal();
        s.run("(defmacro first-key [m] (list 'quote (first (keys m))))");
        s.err_has("(first-key {String Int})", &["first-key"]);
        s.alive();
    }

    #[test]
    fn a_macro_that_ignores_its_bad_argument_still_reports_it() {
        // The argument is converted before the macro runs, so the error
        // does not depend on what the body does with it.
        let mut s = minimal();
        s.run("(defmacro ignore [x] nil)");
        s.err_has("(ignore {a 1})", &["ignore"]);
        s.alive();
    }
}

/// Semantics that hold today and must survive the change.
mod guard {
    use super::*;

    #[test]
    fn every_supported_key_type_still_works() {
        let mut s = minimal();
        s.run("(def m {1 :int true :bool \\c :char \"s\" :str :k :kw})");
        s.is("(count m)", "5");
        s.is("(get m 1)", ":int");
        s.is("(get m true)", ":bool");
        s.is("(get m \\c)", ":char");
        s.is("(get m \"s\")", ":str");
        s.is("(get m :k)", ":kw");
        s.is("(get (assoc m 2 :two) 2)", ":two");
        s.is("(get (assoc m false :f) false)", ":f");
        s.is("(get (assoc m \"t\" :t) \"t\")", ":t");
        s.is("(get (conj m [:z 26]) :z)", "26");
        s.run("(def st #{1 true \\c \"s\" :k})");
        s.is("(count st)", "5");
        s.is("(contains? st \\c)", "true");
        s.is("(contains? (conj st 2) 2)", "true");
        s.is("(count (hash-set 1 2 2 3))", "3");
        s.is("(get (hash-map :a 1 :b 2) :b)", "2");
    }

    #[test]
    fn a_collection_is_fine_as_a_map_value() {
        let mut s = minimal();
        s.is("(get {:v [1 2]} :v)", "[1 2]");
        s.is("(get {:l '(1 2)} :l)", "(1 2)");
        s.is("(get (get {:m {:n 1}} :m) :n)", "1");
        s.is("(get (assoc {} :f 1.5) :f)", "1.5");
        s.is("(get (assoc {} :n nil) :n)", "nil");
    }

    #[test]
    fn a_lookup_with_a_key_that_cannot_be_present_is_a_miss_not_an_error() {
        // "Lookups (get, contains?, dissoc) still answer a miss."
        let mut s = minimal();
        s.is("(get {:a 1} [1])", "nil");
        s.is("(get {:a 1} '(1))", "nil");
        s.is("(get {:a 1} 'a)", "nil");
        s.is("(get {:a 1} 1.5)", "nil");
        s.is("(contains? {:a 1} [1])", "false");
        s.is("(contains? #{1} [1])", "false");
        s.is("(contains? #{1} '(1))", "false");
        s.is("(dissoc {:a 1} [1])", "{:a 1}");
    }

    #[test]
    fn macro_arguments_with_supported_keys_arrive_complete() {
        let mut s = minimal();
        s.run("(defmacro getm [m k] (list 'quote (get m k)))");
        s.run("(defmacro cntm [m] (count m))");
        s.is("(cntm {\"s\" 1 2 3 \\c 4 true 5 :k 6})", "5");
        s.is("(getm {\"s\" 1 2 3 \\c 4 true 5 :k 6} \"s\")", "1");
        s.is("(getm {\"s\" 1 2 3 \\c 4 true 5 :k 6} 2)", "3");
        s.is("(getm {\"s\" 1 2 3 \\c 4 true 5 :k 6} \\c)", "4");
        s.is("(getm {\"s\" 1 2 3 \\c 4 true 5 :k 6} true)", "5");
        s.is("(getm {\"s\" 1 2 3 \\c 4 true 5 :k 6} :k)", "6");
        // A symbol or a collection as a VALUE is fine.
        s.is("(getm {:a b} :a)", "b");
        s.is("(getm {:a (f [x] {:n 1})} :a)", "(f [x] {:n 1})");
    }

    #[test]
    fn a_string_key_and_a_keyword_key_stay_distinct_in_a_macro_argument() {
        let mut s = minimal();
        s.run("(defmacro getm [m k] (list 'quote (get m k)))");
        s.is("(getm {\"a\" str :a kw} \"a\")", "str");
        s.is("(getm {\"a\" str :a kw} :a)", "kw");
    }

    #[test]
    fn map_and_set_literals_in_an_expansion_are_built_normally() {
        let mut s = minimal();
        s.run("(defmacro wrap [k v] (list 'hash-map k v))");
        s.is("(get (wrap :a 1) :a)", "1");
        s.run("(defmacro ret-arg [x] x)");
        s.is("(get (ret-arg {:a (+ 1 1)}) :a)", "2");
        s.is("(contains? (ret-arg #{1 2}) 2)", "true");
    }
}
