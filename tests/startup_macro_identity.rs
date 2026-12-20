//! Change 4 of `proposals/startup-cost.md`, "what the real version needs":
//! a macro is not callable as a function, and macros across namespaces.
//!
//!     cargo test --test startup_macro_identity -- --test-threads=1

mod startup_support;
use startup_support::minimal;

const MY_OR: &str = "(defmacro my-or [a b] `(let [t# ~a] (if t# t# ~b)))";
const VALUE_OF_MACRO: &str = "cannot take the value of a macro";

/// What the proposal introduces. Every test here fails on `feat/atoms`.
mod new_behaviour {
    use super::*;

    // "In call position it expands, and anywhere else it is an error that
    // says so ("cannot take the value of a macro"), not an undefined
    // variable."

    #[test]
    fn a_bare_macro_name_is_a_value_of_a_macro_error() {
        let mut s = minimal();
        s.run(MY_OR);
        s.err_has("my-or", &[VALUE_OF_MACRO, "my-or"]);
        s.alive();
        s.is("(my-or false 3)", "3");
    }

    #[test]
    fn passing_a_macro_as_an_argument_is_a_value_of_a_macro_error() {
        let mut s = minimal();
        s.run(MY_OR);
        s.err_has("(map my-or '(1 2))", &[VALUE_OF_MACRO]);
        s.err_has("(reduce my-or false '(1 2))", &[VALUE_OF_MACRO]);
        s.alive();
    }

    #[test]
    fn binding_a_macro_to_a_name_is_a_value_of_a_macro_error() {
        let mut s = minimal();
        s.run(MY_OR);
        s.err_has("(let [f my-or] 1)", &[VALUE_OF_MACRO]);
        s.err_has("(def alias my-or)", &[VALUE_OF_MACRO]);
        s.err_has("(defn get-it [] my-or)", &[VALUE_OF_MACRO]);
        s.err_has("[my-or]", &[VALUE_OF_MACRO]);
        s.alive();
    }

    #[test]
    fn a_prelude_macro_name_is_a_value_of_a_macro_error() {
        let mut s = minimal();
        s.err_has("defn", &[VALUE_OF_MACRO]);
        s.err_has("(map cond '(1 2))", &[VALUE_OF_MACRO]);
        s.alive();
    }

    #[test]
    fn the_error_names_the_macro_and_nothing_else() {
        let mut s = minimal();
        s.run(MY_OR);
        assert_eq!(s.err("my-or"), "cannot take the value of a macro: my-or");
        assert_eq!(s.err("(map cond '(1 2))"), "cannot take the value of a macro: cond");
    }

    #[test]
    fn a_global_named_like_a_macro_still_has_a_value() {
        let mut s = minimal();
        s.run(MY_OR);
        s.run("(def my-or 5)");
        s.is("my-or", "5");
        s.is("(+ my-or 1)", "6");
    }

    #[test]
    fn a_macro_defined_into_another_namespace_runs_its_body_there() {
        // (defmacro lib.a/late …) typed in app.b: the macro belongs to
        // lib.a, and its function is lowered there.
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defn build [x] (list 'core/+ x 1000))");
        s.run("(in-ns app.b)");
        s.run("(defn build [x] :wrong)");
        s.run("(defmacro lib.a/late [x] (build x))");
        s.is("(lib.a/late 1)", "1001");
        s.run("(in-ns lib.a)");
        s.is("(late 2)", "1002");
    }

    #[test]
    fn a_macro_defined_into_another_namespace_keeps_its_template_symbols_where_it_was_typed() {
        // The reader qualifies template symbols when it reads the defmacro,
        // so they belong to the namespace the form was typed in, not to the
        // macro's (test plan, open question Q4).
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defn helper [x] :lib-a)");
        s.run("(in-ns app.b)");
        s.run("(defn helper [x] :app-b)");
        s.run("(defmacro lib.a/tm [x] `(helper ~x))");
        s.is("(macroexpand '(lib.a/tm 1))", "(app.b/helper 1)");
        s.is("(lib.a/tm 1)", ":app-b");
    }

    #[test]
    fn a_qualified_macro_name_from_another_namespace_is_a_value_of_a_macro_error() {
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defmacro twice [x] `(do ~x ~x))");
        s.run("(in-ns app.b)");
        s.err_has("lib.a/twice", &[VALUE_OF_MACRO]);
        s.alive();
    }
}

/// Semantics that hold today and must survive the change.
mod guard {
    use super::*;

    // ---- the macro function has no name the program can reach -----------

    #[test]
    fn the_macro_function_is_not_reachable_by_a_mangled_name() {
        // The spike binds `__macro__my-or` as an ordinary global, which
        // user code can call. The real version binds nothing.
        let mut s = minimal();
        s.run(MY_OR);
        s.is("(my-or false 3)", "3"); // make sure it has been compiled
        s.err("(__macro__my-or 1 2)");
        s.err("__macro__my-or");
        s.alive();
    }

    #[test]
    fn a_user_global_with_the_mangled_name_does_not_replace_the_macro() {
        // On the spike, redefining `__macro__m` replaces the macro's body.
        let mut s = minimal();
        s.run("(defmacro m [x] (list '+ x 1))");
        s.is("(m 1)", "2");
        s.run("(def __macro__m (fn [x] (list '+ x 1000)))");
        s.is("(m 1)", "2");
        s.run("(def __macro__m 5)");
        s.is("(m 1)", "2");
        s.is("__macro__m", "5");
    }

    #[test]
    fn a_user_global_with_the_mangled_name_defined_first_is_untouched() {
        // On the spike, defining macro `m` overwrites a user's `__macro__m`.
        let mut s = minimal();
        s.run("(def __macro__m 5)");
        s.run("(defmacro m [x] (list '+ x 1))");
        s.is("(m 1)", "2");
        s.is("__macro__m", "5");
    }

    #[test]
    fn using_a_macro_as_a_value_is_an_error_and_the_session_survives() {
        // Today the error is "undefined variable"; the proposal changes
        // the message (new_behaviour above), not the fact.
        let mut s = minimal();
        s.run(MY_OR);
        s.err("my-or");
        s.err("(map my-or '(1 2))");
        s.err("(let [f my-or] (f 1 2))");
        s.alive();
        s.is("(my-or false 3)", "3");
    }

    // ---- macros across namespaces ----------------------------------------

    #[test]
    fn a_template_resolves_its_symbols_in_the_macros_namespace() {
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defn helper [x] (* x 2))");
        s.run("(defmacro tmpl [x] `(helper ~x))");
        s.run("(in-ns app.b)");
        s.is("(lib.a/tmpl 4)", "8");
        s.is("(macroexpand '(lib.a/tmpl 4))", "(lib.a/helper 4)");
        // A same-named function in the calling namespace is not picked up.
        s.run("(defn helper [x] :wrong)");
        s.is("(lib.a/tmpl 4)", "8");
    }

    #[test]
    fn a_gensym_macro_from_another_namespace() {
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defmacro lib-or [a b] `(let [t# ~a] (if t# t# ~b)))");
        s.run("(in-ns app.b)");
        s.is("(lib.a/lib-or false 5)", "5");
        s.is("(let [t 9] (lib.a/lib-or false t))", "9");
        s.is("(lib.a/lib-or (lib.a/lib-or false false) 7)", "7");
    }

    #[test]
    fn a_macro_from_another_namespace_receives_the_callers_forms_unchanged() {
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defmacro show [x] `(quote ~x))");
        s.run("(defmacro head [x] (list 'quote (first x)))");
        s.run("(in-ns app.b)");
        s.is("(lib.a/show (f x [1 :k]))", "(f x [1 :k])");
        s.is("(lib.a/head (g 1))", "g");
    }

    #[test]
    fn an_expansion_reads_the_callers_locals_across_namespaces() {
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defmacro add1 [x] `(core/+ ~x 1))");
        s.run("(in-ns app.b)");
        s.is("(let [n 41] (lib.a/add1 n))", "42");
        s.run("(def top 1)");
        s.is("(lib.a/add1 top)", "2");
    }

    #[test]
    fn two_namespaces_may_each_define_a_macro_of_the_same_name() {
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defmacro which [] :a)");
        s.run("(in-ns lib.b)");
        s.run("(defmacro which [] :b)");
        s.is("(which)", ":b");
        s.is("(lib.a/which)", ":a");
        s.run("(in-ns lib.a)");
        s.is("(which)", ":a");
        s.is("(lib.b/which)", ":b");
    }

    #[test]
    fn a_macro_defined_in_a_user_namespace_through_the_ns_macro() {
        let mut s = minimal();
        s.run("(ns my.app)");
        s.run("(defn twice-fn [x] (* 2 x))");
        s.run("(defmacro twice [x] `(twice-fn ~x))");
        s.is("(twice 21)", "42");
        s.run("(ns other.app)");
        s.is("(my.app/twice 4)", "8");
    }

    #[test]
    fn prelude_macros_work_from_a_user_namespace() {
        // `defn` and `cond` live in namespace core and are called from
        // everywhere: the common cross-namespace case.
        let mut s = minimal();
        s.run("(ns my.app)");
        s.run("(defn sign [n] (cond (< n 0) :neg (= n 0) :zero :else :pos))");
        s.is("(sign -1)", ":neg");
        s.is("(sign 0)", ":zero");
        s.is("(sign 5)", ":pos");
        s.run("(ns other.app)");
        s.is("(my.app/sign 3)", ":pos");
    }

    #[test]
    fn a_macro_in_another_namespace_can_be_redefined_there() {
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defmacro v [] 1)");
        s.run("(in-ns app.b)");
        s.is("(lib.a/v)", "1");
        s.run("(in-ns lib.a)");
        s.run("(defmacro v [] 2)");
        s.run("(in-ns app.b)");
        s.is("(lib.a/v)", "2");
    }
}
