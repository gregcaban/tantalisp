//! Change 4 of `proposals/startup-cost.md`: a macro is a function from forms
//! to a form, compiled once and called with its argument forms as data.
//!
//! This file covers what a macro body may say and what it sees: parameter
//! binding and shadowing, when argument forms and the body are evaluated,
//! which values cross the form/value boundary in each direction, where an
//! expansion may appear, redefinition, and errors.
//!
//! Oracle for expected values: Clojure (and SBCL where Clojure's namespace
//! qualification makes it inapplicable).
//!
//!     cargo test --test startup_macro_semantics -- --test-threads=1

mod startup_support;
use startup_support::minimal;

const SHOW: &str = "(defmacro show [x] `(quote ~x))";
const MY_OR: &str = "(defmacro my-or [a b] `(let [t# ~a] (if t# t# ~b)))";

/// What the proposal introduces. Every test here fails on `feat/atoms`.
mod new_behaviour {
    use super::*;

    // ---- parameters are variables, not text to substitute --------------

    #[test]
    fn a_parameter_can_be_rebound_by_let() {
        // The proposal's own example. Substitution replaces the binding
        // name itself with (quote hello).
        let mut s = minimal();
        s.run("(defmacro shadow [x] (let [x (list 'quote x)] x))");
        s.is("(shadow hello)", "hello");
    }

    #[test]
    fn a_rebound_parameter_is_what_the_template_sees() {
        let mut s = minimal();
        s.run("(defmacro rebound [x] (let [x (list '+ x 1)] `(* 2 ~x)))");
        s.is("(rebound 4)", "10");
    }

    #[test]
    fn a_parameter_can_be_shadowed_by_an_inner_fn_parameter() {
        let mut s = minimal();
        s.run("(defmacro inner-fn [x] ((fn [x] (list 'quote x)) 5))");
        s.is("(inner-fn 9)", "5");
    }

    #[test]
    fn a_quoted_symbol_spelled_like_a_parameter_stays_a_symbol() {
        // 'x in the body is the symbol x, whatever x is bound to.
        // Substitution answers (quote 5).
        let mut s = minimal();
        s.run("(defmacro name-of-param [x] (list 'quote 'x))");
        s.is("(name-of-param 5)", "x");
    }

    #[test]
    fn a_quoted_list_mentioning_a_parameter_name_is_left_alone() {
        let mut s = minimal();
        s.run("(defmacro lit [x] (list 'quote '(a x b)))");
        s.is("(lit 5)", "(a x b)");
    }

    #[test]
    fn rebinding_does_not_leak_between_parameters() {
        // y is rebound to x's form and x to y's: each keeps its own value.
        let mut s = minimal();
        s.run("(defmacro swap-args [x y] (let [tmp x x y y tmp] (list 'list x y)))");
        s.is("(swap-args 1 2)", "(2 1)");
    }

    // ---- the body is an ordinary function body -------------------------

    #[test]
    fn a_macro_body_may_call_other_macros() {
        // "A macro is an ordinary function": its own code is macro-expanded
        // like any function body. Today `cond` in a macro's code (not its
        // template) is an undefined variable.
        let mut s = minimal();
        s.run("(defmacro kind [x] (cond (list? x) :list (symbol? x) :symbol :else :other))");
        s.is("(kind (+ 1 2))", ":list");
        s.is("(kind foo)", ":symbol");
        s.is("(kind 5)", ":other");
    }

    #[test]
    fn a_macro_body_may_use_a_user_macro_defined_before_it() {
        let mut s = minimal();
        s.run("(defmacro unless2 [c a b] `(if ~c ~b ~a))");
        s.run("(defmacro pick [x] (unless2 (list? x) :atom :list))");
        s.is("(pick (a b))", ":list");
        s.is("(pick 1)", ":atom");
    }

    #[test]
    fn a_macro_reaches_a_nested_variadic_lambda_before_any_form_was_compiled() {
        // Nothing here builds an entry function before the macro runs, so
        // the variadic lambda inside `helper` must already be known to the
        // runtime as one that packs its arguments.
        let mut s = minimal();
        s.run("(def apply2 (fn [f] (f 1 2)))");
        s.run("(def helper (fn [] (apply2 (fn [& xs] (count xs)))))");
        s.run("(defmacro m [] (helper))");
        s.is("(m)", "2");
        s.run("(defmacro inline [] ((fn [f] (f 1 2 3)) (fn [a & more] (count more))))");
        s.is("(inline)", "2");
    }

    // ---- arity ---------------------------------------------------------

    #[test]
    fn too_many_arguments_is_an_error() {
        // Substitution silently drops the extra argument and answers 3.
        let mut s = minimal();
        s.run("(defmacro two [a b] (list '+ a b))");
        s.err("(two 1 2 3)");
        s.alive();
        s.is("(two 1 2)", "3");
    }

    #[test]
    fn too_few_arguments_is_a_reported_error_naming_the_macro() {
        // Today: an index-out-of-bounds panic inside the expander.
        let mut s = minimal();
        s.run("(defmacro two [a b] (list '+ a b))");
        s.err_has("(two 1)", &["two"]);
        s.alive();
        s.is("(two 1 2)", "3");
    }

    #[test]
    fn too_few_arguments_before_a_rest_parameter_is_an_error() {
        let mut s = minimal();
        s.run("(defmacro at-least-two [a b & more] (list 'quote (list a b more)))");
        s.err_has("(at-least-two 1)", &["at-least-two"]);
        s.is("(at-least-two 1 2)", "(1 2 ())");
    }

    // ---- errors name the macro ------------------------------------------

    #[test]
    fn a_failing_macro_body_names_the_macro() {
        let mut s = minimal();
        s.run("(defmacro headq [x] (list 'quote (first x)))");
        s.err_has("(headq 5)", &["headq"]);
        s.alive();
        s.is("(headq (a b))", "a");
    }

    #[test]
    fn an_undefined_function_in_a_macro_body_names_the_macro() {
        let mut s = minimal();
        s.run("(defmacro uses-missing [x] (no-such-helper-fn x))");
        s.err_has("(uses-missing 1)", &["uses-missing", "no-such-helper-fn"]);
        s.alive();
    }

    // ---- namespaces ------------------------------------------------------

    #[test]
    fn a_macro_body_resolves_names_in_the_macros_own_namespace() {
        // "The function should be lowered in the macro's own namespace."
        // Today the body is evaluated in the CALLER's namespace: the first
        // call is an undefined variable.
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defn build [x] (list 'core/+ x 1000))");
        s.run("(defmacro bodycall [x] (build x))");
        s.run("(in-ns app.b)");
        s.is("(lib.a/bodycall 1)", "1001");
    }

    #[test]
    fn a_callers_same_named_function_does_not_capture_the_macro_body() {
        // Today the caller's `build` is the one the macro body calls.
        let mut s = minimal();
        s.run("(in-ns lib.a)");
        s.run("(defn build [x] (list 'core/+ x 1000))");
        s.run("(defmacro bodycall [x] (build x))");
        s.run("(in-ns app.b)");
        s.run("(defn build [x] :wrong)");
        s.is("(lib.a/bodycall 1)", "1001");
    }
}

/// Semantics that hold today and must survive the change.
mod guard {
    use super::*;

    // ---- argument forms are not evaluated ------------------------------

    #[test]
    fn an_unused_argument_form_is_never_evaluated() {
        let mut s = minimal();
        s.run("(defmacro ignore [x] nil)");
        s.is("(ignore (undefined-fn 1))", "nil");
        s.run("(def c (atom 0))");
        s.run("(ignore (reset! c 99))");
        s.is("(deref c)", "0");
    }

    #[test]
    fn an_argument_form_placed_twice_is_evaluated_twice() {
        let mut s = minimal();
        s.run("(def c (atom 0))");
        s.run("(defmacro twice [x] `(do ~x ~x))");
        s.is("(twice (swap! c inc))", "2");
        s.is("(deref c)", "2");
    }

    #[test]
    fn an_argument_bound_through_a_gensym_is_evaluated_once() {
        let mut s = minimal();
        s.run(MY_OR);
        s.run("(def c (atom 0))");
        s.is("(my-or (swap! c inc) :never)", "1");
        s.is("(deref c)", "1");
    }

    #[test]
    fn the_untaken_branch_of_an_expansion_is_not_evaluated() {
        let mut s = minimal();
        s.run(MY_OR);
        s.run("(def c (atom 0))");
        s.is("(my-or 7 (reset! c 99))", "7");
        s.is("(deref c)", "0");
    }

    #[test]
    fn the_macro_sees_the_argument_form_not_its_value() {
        let mut s = minimal();
        s.run("(defmacro head [x] (list 'quote (first x)))");
        s.is("(head (foo 1 2))", "foo");
        s.run("(defmacro argc [x] (count x))");
        s.is("(argc (+ 1 2))", "3");
    }

    #[test]
    fn a_macro_call_inside_an_argument_arrives_unexpanded() {
        let mut s = minimal();
        s.run(MY_OR);
        s.run("(defmacro head [x] (list 'quote (first x)))");
        s.is("(head (my-or a b))", "my-or");
    }

    // ---- the body runs at expansion time, once per expansion -----------

    #[test]
    fn the_body_runs_once_per_expansion_not_once_per_call_of_the_expansion() {
        let mut s = minimal();
        s.run("(def n (atom 0))");
        s.run("(defmacro tick [] (do (reset! n (+ (deref n) 1)) 1))");
        s.is("(tick)", "1");
        s.is("(deref n)", "1");
        s.run("(defn tf [] (tick))"); // expanded here, once
        s.is("(deref n)", "2");
        s.is("(tf)", "1");
        s.is("(tf)", "1");
        s.is("(deref n)", "2");
    }

    #[test]
    fn a_macro_can_compute_at_expansion_time() {
        let mut s = minimal();
        s.run("(defmacro plus1 [n] (+ n 1))");
        s.is("(plus1 41)", "42");
        s.is("(plus1 1.5)", "2.5");
        s.run("(defmacro strm [x] (str x \"!\"))");
        s.is("(strm \"hi\")", "hi!");
        s.is("(strm sym)", "sym!");
        s.is("(strm :k)", ":k!");
        s.is("(strm 5)", "5!");
    }

    #[test]
    fn a_macro_may_call_a_function_defined_after_it_and_before_its_first_use() {
        // Common Lisp semantics, and what Tantalisp does today (the body is
        // not resolved until the first expansion). Clojure rejects the
        // defmacro. See the test plan, open question Q3.
        let mut s = minimal();
        s.run("(defmacro lm [x] (late-helper x))");
        s.run("(defn late-helper [x] (list '+ x 1))");
        s.is("(lm 5)", "6");
    }

    // ---- a helper called by the body is late-bound ----------------------

    #[test]
    fn a_macro_sees_a_redefined_helper_function() {
        // The macro function is compiled once; the helper it calls must
        // still be looked up when the macro runs. On the spike branch the
        // compiled macro keeps calling the OLD helper (answers 2, then 2).
        let mut s = minimal();
        s.run("(defn helper [x] (list '+ x 1))");
        s.run("(defmacro hm [x] (helper x))");
        s.is("(hm 1)", "2");
        s.run("(defn helper [x] (list '+ x 100))");
        s.is("(hm 1)", "101");
    }

    #[test]
    fn a_macro_sees_a_helper_redefined_with_a_different_return_type() {
        let mut s = minimal();
        s.run("(defn helper [x] (list '+ x 1))");
        s.run("(defmacro hm [x] (helper x))");
        s.is("(hm 1)", "2");
        s.run("(defn helper [x] \"str\")");
        s.is("(hm 1)", "str");
        s.run("(defn helper [x] 7)");
        s.is("(hm 1)", "7");
    }

    #[test]
    fn a_macro_sees_a_redefined_global_value() {
        let mut s = minimal();
        s.run("(def limit 10)");
        s.run("(defmacro lim [] limit)");
        s.is("(lim)", "10");
        s.run("(def limit 20)");
        s.is("(lim)", "20");
        s.run("(def limit \"none\")");
        s.is("(lim)", "none");
    }

    // ---- redefinition of the macro itself -------------------------------

    #[test]
    fn redefining_a_macro_changes_later_expansions_only() {
        let mut s = minimal();
        s.run("(defmacro mm [] 1)");
        s.run("(defn usemm [] (mm))");
        s.is("(mm)", "1");
        s.run("(defmacro mm [] 2)");
        s.is("(mm)", "2");
        s.is("(usemm)", "1"); // expanded before the redefinition
        s.run("(defn usemm2 [] (mm))");
        s.is("(usemm2)", "2");
    }

    #[test]
    fn redefining_a_macro_with_a_different_parameter_list() {
        let mut s = minimal();
        s.run("(defmacro m [a] `(list ~a))");
        s.is("(m 1)", "(1)");
        s.run("(defmacro m [a b] `(list ~b ~a))");
        s.is("(m 1 2)", "(2 1)");
        s.run("(defmacro m [& all] (count all))");
        s.is("(m 1 2 3 4)", "4");
        s.is("(m)", "0");
    }

    #[test]
    fn redefining_a_macro_many_times_keeps_the_latest() {
        let mut s = minimal();
        for i in 0..40 {
            s.run(&format!("(defmacro m [x] (list '+ x {i}))"));
            s.is("(m 1)", &(i + 1).to_string());
        }
    }

    // ---- argument forms of every kind arrive intact ---------------------

    #[test]
    fn scalar_arguments_round_trip() {
        let mut s = minimal();
        s.run(SHOW);
        s.is("(show 5)", "5");
        s.is("(show -5)", "-5");
        s.is("(show 9223372036854775807)", "9223372036854775807");
        s.is("(show -9223372036854775808)", "-9223372036854775808");
        s.is("(show 1.5)", "1.5");
        s.is("(show -1.5)", "-1.5");
        s.is("(show true)", "true");
        s.is("(show false)", "false");
        s.is("(show nil)", "nil");
        s.is("(show \\a)", "\\a");
        s.is("(show :k)", ":k");
        s.is("(show :a/b)", ":a/b");
        s.is("(show \"s\")", "s");
        s.is("(show \"\")", "");
        s.is("(= (show \"a\\\"b\") \"a\\\"b\")", "true");
    }

    #[test]
    fn symbol_arguments_round_trip_with_their_namespace() {
        let mut s = minimal();
        s.run(SHOW);
        s.is("(show foo)", "foo");
        s.is("(show foo/bar)", "foo/bar");
        s.is("(show a.b.c/d)", "a.b.c/d");
        s.is("(show +)", "+");
        s.is("(show x@Int)", "(@ x Int)");
        s.is("(show &)", "&");
    }

    #[test]
    fn collection_arguments_round_trip() {
        let mut s = minimal();
        s.run(SHOW);
        s.is("(show ())", "()");
        s.is("(show [])", "[]");
        s.is("(show (a b c))", "(a b c)");
        s.is("(show [a b c])", "[a b c]");
        s.is("(show (a nil b))", "(a nil b)");
        s.is("(show [true false nil])", "[true false nil]");
        s.is("(show (a (b [c {:k d}])))", "(a (b [c {:k d}]))");
        s.is("(show (((((((((deep))))))))))", "(((((((((deep)))))))))");
        s.is("(show {:a b})", "{:a b}");
        s.is("(show #{:only})", "#{:only}");
        s.is("(show 'a)", "(quote a)");
        s.is("(show (fn [x] (+ x 1)))", "(fn [x] (+ x 1))");
    }

    #[test]
    fn map_and_set_arguments_keep_every_entry() {
        // Printed order of a map or set is not stable; ask for the parts.
        let mut s = minimal();
        s.run("(defmacro getm [m k] (list 'quote (get m k)))");
        s.is("(getm {:a 1 :b [1 2] :c (f x)} :a)", "1");
        s.is("(getm {:a 1 :b [1 2] :c (f x)} :b)", "[1 2]");
        s.is("(getm {:a 1 :b [1 2] :c (f x)} :c)", "(f x)");
        s.is("(getm {1 one \"s\" str \\c chr true yes} 1)", "one");
        s.is("(getm {1 one \"s\" str \\c chr true yes} \"s\")", "str");
        s.is("(getm {1 one \"s\" str \\c chr true yes} \\c)", "chr");
        s.is("(getm {1 one \"s\" str \\c chr true yes} true)", "yes");
        s.run("(defmacro cntm [c] (count c))");
        s.is("(cntm {:a 1 :b 2 :c 3})", "3");
        s.is("(cntm #{1 2 3 4})", "4");
        s.run("(defmacro hasm [c k] (contains? c k))");
        s.is("(hasm #{:a 1 \"s\"} \"s\")", "true");
        s.is("(hasm #{:a 1 \"s\"} :b)", "false");
    }

    #[test]
    fn a_long_argument_form_round_trips() {
        let mut s = minimal();
        s.run(SHOW);
        let items: Vec<String> = (0..400).map(|i| i.to_string()).collect();
        let form = format!("({})", items.join(" "));
        s.is(&format!("(show {form})"), &form);
        s.run("(defmacro sum-form [x] (cons '+ x))");
        s.is(&format!("(sum-form {form})"), "79800");
    }

    #[test]
    fn a_deeply_nested_argument_form_round_trips() {
        let mut s = minimal();
        s.run(SHOW);
        let depth = 60;
        let form = format!("{}x{}", "(".repeat(depth), ")".repeat(depth));
        s.is(&format!("(show {form})"), &form);
    }

    #[test]
    fn an_argument_spelled_like_a_gensym_template_is_untouched() {
        // name# has its meaning only in the macro's own body.
        let mut s = minimal();
        s.run(SHOW);
        s.is("(show t#)", "t#");
        s.is("(show (let [t# 1] t#))", "(let [t# 1] t#)");
    }

    // ---- the macro can inspect the forms it receives -------------------

    #[test]
    fn a_macro_can_tell_what_kind_of_form_it_received() {
        // Nested ifs: `cond` in a macro's own code does not work today (see
        // new_behaviour::a_macro_body_may_call_other_macros).
        let mut s = minimal();
        s.run(
            "(defmacro kind [x] \
               (if (list? x) :list (if (symbol? x) :symbol (if (int? x) :int \
               (if (string? x) :string (if (vector? x) :vector \
               (if (keyword? x) :keyword (if (map? x) :map :other))))))))",
        );
        // One macro, called with arguments of seven different runtime tags.
        s.is("(kind (+ 1 2))", ":list");
        s.is("(kind foo)", ":symbol");
        s.is("(kind 5)", ":int");
        s.is("(kind \"s\")", ":string");
        s.is("(kind [1 2])", ":vector");
        s.is("(kind :k)", ":keyword");
        s.is("(kind {:a 1})", ":map");
        s.is("(kind 1.5)", ":other");
        // …and again in a different order, now that every clone exists.
        s.is("(kind {:a 1})", ":map");
        s.is("(kind 5)", ":int");
        s.is("(kind (+ 1 2))", ":list");
    }

    #[test]
    fn a_macro_can_take_forms_apart() {
        let mut s = minimal();
        s.run("(defmacro symeq [x] (if (= x 'foo) :foo :other))");
        s.is("(symeq foo)", ":foo");
        s.is("(symeq bar)", ":other");
        s.run("(defmacro nthm [x] (nth x 1))");
        s.is("(nthm (9 8 7))", "8");
        s.is("(nthm [9 8 7])", "8");
        s.run("(defmacro getk [x] (get x :k))");
        s.is("(getk {:k 42})", "42");
        s.run("(defmacro cnt [x] (count x))");
        s.is("(cnt [a b c])", "3");
        s.is("(cnt (a b))", "2");
        s.is("(cnt \"four\")", "4");
        s.run("(defmacro rev [x] (cons 'list (reverse x)))");
        s.is("(rev (1 2 3))", "(3 2 1)");
    }

    #[test]
    fn a_failed_first_call_does_not_break_later_calls() {
        // The first call of a macro compiles it. A first call that fails
        // must not leave a half-registered function behind.
        let mut s = minimal();
        s.run("(defmacro headq [x] (list 'quote (first x)))");
        s.err("(headq 5)");
        s.is("(headq (a b))", "a");
        s.err("(headq 5)");
        s.is("(headq [c d])", "c");
        s.alive();
    }

    // ---- rest parameters -------------------------------------------------

    #[test]
    fn a_rest_parameter_collects_zero_or_more_forms() {
        let mut s = minimal();
        s.run("(defmacro cnt [& xs] (count xs))");
        s.is("(cnt)", "0");
        s.is("(cnt a)", "1");
        s.is("(cnt a b c)", "3");
        s.run("(defmacro rest-empty? [& r] (empty? r))");
        s.is("(rest-empty?)", "true");
        s.is("(rest-empty? 1)", "false");
        s.run("(defmacro lst [a & r] `(list ~a ~@r))");
        s.is("(lst 1)", "(1)");
        s.is("(lst 1 2 3)", "(1 2 3)");
        s.run("(defmacro rest-kind [a & r] (if (list? r) :list :not-list))");
        s.is("(rest-kind 1)", ":list");
        s.is("(rest-kind 1 2)", ":list");
    }

    #[test]
    fn a_rest_parameter_keeps_argument_order_and_structure() {
        let mut s = minimal();
        s.run("(defmacro quote-rest [& r] (list 'quote r))");
        s.is("(quote-rest a (b c) [d] \"e\" :f 1 2.5 nil)", "(a (b c) [d] e :f 1 2.5 nil)");
    }

    // ---- what a macro may return ----------------------------------------

    #[test]
    fn a_macro_may_return_any_literal() {
        let mut s = minimal();
        s.run("(defmacro ret-str [] \"hello\")");
        s.is("(ret-str)", "hello");
        s.run("(defmacro ret-kw [] :k)");
        s.is("(ret-kw)", ":k");
        s.run("(defmacro ret-nil [] nil)");
        s.is("(ret-nil)", "nil");
        s.run("(defmacro ret-float [] 1.5)");
        s.is("(ret-float)", "1.5");
        s.run("(defmacro ret-true [] true)");
        s.is("(ret-true)", "true");
        s.run("(defmacro ret-false [] false)");
        s.is("(ret-false)", "false");
        s.run("(defmacro ret-char [] \\a)");
        s.is("(ret-char)", "\\a");
        s.run("(defmacro ret-empty [] '())");
        s.is("(ret-empty)", "()");
        s.run("(defmacro ret-int [] -7)");
        s.is("(ret-int)", "-7");
    }

    #[test]
    fn a_returned_form_is_evaluated_as_code() {
        let mut s = minimal();
        s.run("(defmacro ret-arg [x] x)");
        s.is("(ret-arg (+ 1 2))", "3");
        s.is("(ret-arg [1 (+ 1 1)])", "[1 2]");
        s.is("(ret-arg {:a (+ 1 1)})", "{:a 2}");
        s.is("(ret-arg \"s\")", "s");
        s.is("(ret-arg nil)", "nil");
        s.run("(defmacro ret-vec [x] `[~x ~x])");
        s.is("(ret-vec 2)", "[2 2]");
        s.run("(defmacro ret-fn [] `(fn [x] (* x 2)))");
        s.is("((ret-fn) 4)", "8");
    }

    #[test]
    fn a_returned_symbol_is_resolved_where_the_macro_was_called() {
        let mut s = minimal();
        s.run("(defmacro v [] 'y)");
        s.is("(let [y 3] (v))", "3");
        s.run("(defn f [y] (v))");
        s.is("(f 8)", "8");
    }

    #[test]
    fn a_macro_returning_a_runtime_only_value_is_a_reported_error() {
        let mut s = minimal();
        s.run("(defmacro emb [] (atom 1))");
        s.err("(emb)");
        s.alive();
        s.run("(defmacro emb2 [] (list (fn [x] x) 1))");
        s.err("(emb2)");
        s.alive();
    }

    // ---- an expansion is expanded again ----------------------------------

    #[test]
    fn an_expansion_containing_macro_calls_is_expanded_again() {
        let mut s = minimal();
        s.run("(defmacro unless2 [c & body] `(if ~c nil (do ~@body)))");
        s.run("(defmacro unless-zero [n & body] `(unless2 (= ~n 0) ~@body))");
        s.is("(unless-zero 1 :a :b)", ":b");
        s.is("(unless-zero 0 :a :b)", "nil");
    }

    #[test]
    fn a_macro_may_expand_into_a_call_of_itself() {
        let mut s = minimal();
        s.run(
            "(defmacro my-and [& forms] \
               (if (empty? forms) true \
                 (if (empty? (rest forms)) (first forms) \
                   `(let [v# ~(first forms)] (if v# (my-and ~@(rest forms)) v#)))))",
        );
        s.is("(my-and)", "true");
        s.is("(my-and 1)", "1");
        s.is("(my-and 1 2 3)", "3");
        s.is("(my-and 1 false 3)", "false");
        s.is("(my-and 1 nil 3)", "nil");
        let many: Vec<String> = (1..=30).map(|i| i.to_string()).collect();
        s.is(&format!("(my-and {})", many.join(" ")), "30");
    }

    #[test]
    fn a_macro_may_expand_into_definitions() {
        let mut s = minimal();
        s.run("(defmacro mydefn [name params & body] `(def ~name (fn ~params ~@body)))");
        s.is("(mydefn sq [x] (* x x))", "#<lambda>");
        s.is("(sq 7)", "49");
        s.run("(defmacro def2 [a b v] `(do (def ~a ~v) (def ~b ~v)))");
        s.run("(def2 aa bb 3)");
        s.is("(+ aa bb)", "6");
        s.run("(defmacro defpair [a b] `(do (def ~a (fn [] :a)) (def ~b (fn [] :b))))");
        s.run("(defpair fa fb)");
        s.is("(list (fa) (fb))", "(:a :b)");
    }

    #[test]
    fn a_macro_may_expand_into_a_macro_definition() {
        let mut s = minimal();
        s.run("(defmacro defconst-macro [name v] `(defmacro ~name [] ~v))");
        s.run("(defconst-macro seven 7)");
        s.is("(seven)", "7");
        s.run("(defconst-macro eight 8)");
        s.is("(+ (seven) (eight))", "15");
    }

    // ---- an expansion may appear anywhere an expression may -------------

    #[test]
    fn macro_calls_work_in_every_expression_position() {
        let mut s = minimal();
        s.run(MY_OR);
        s.run("(defmacro add1 [x] `(+ ~x 1))");
        s.is("(let [a (add1 1)] a)", "2");
        s.is("(if (my-or false true) :y :n)", ":y");
        s.is("(+ (add1 1) (add1 2))", "5");
        s.is("[(add1 1) (add1 2)]", "[2 3]");
        s.is("{:a (add1 1)}", "{:a 2}");
        s.is("((fn [x] (add1 x)) 5)", "6");
        s.is("(map (fn [x] (add1 x)) '(1 2 3))", "(2 3 4)");
        s.is("(add1 (add1 (add1 0)))", "3");
        s.is("(my-or (my-or false false) (my-or false 9))", "9");
        s.run("(def from-macro (add1 41))");
        s.is("from-macro", "42");
        s.is("(do (add1 1) (add1 2))", "3");
    }

    #[test]
    fn an_expansion_sees_the_locals_around_the_call() {
        let mut s = minimal();
        s.run("(defmacro add1 [x] `(+ ~x 1))");
        s.is("(let [x 10] (add1 x))", "11");
        s.run("(defn f [a b] (add1 (* a b)))");
        s.is("(f 3 4)", "13");
        s.run("(defn mk [n] (fn [x] (add1 (+ x n))))");
        s.is("((mk 10) 5)", "16");
    }

    #[test]
    fn a_recur_inside_an_expansion_stays_in_tail_position() {
        let mut s = minimal();
        s.run("(defmacro when3 [c & body] `(if ~c (do ~@body) nil))");
        s.run(MY_OR);
        s.is("(loop [i 0 acc 0] (when3 (< i 100000) (recur (+ i 1) (+ acc i))))", "nil");
        s.run("(defn lp [n] (loop [i 0 acc 0] (if (my-or (= i n) false) acc (recur (+ i 1) (+ acc i)))))");
        s.is("(lp 10)", "45");
        s.is("(lp 100000)", "4999950000");
    }

    #[test]
    fn a_macro_defined_and_used_in_one_source_string() {
        // Forms are evaluated one at a time, in order: a macro call needs
        // the macro, and the functions its body calls, to be callable.
        let mut s = minimal();
        s.is(
            "(defn h [x] (list '* x 3)) (defmacro triple [x] (h x)) (def nine (triple 3)) (+ nine (triple 1))",
            "12",
        );
    }

    // ---- shadowing at the call site ---------------------------------------

    #[test]
    fn an_argument_naming_another_parameter_is_not_substituted_again() {
        // The call passes the caller's `y` as x and the caller's `x` as y.
        let mut s = minimal();
        s.run("(defmacro m2 [x y] `(list ~x ~y))");
        s.is("(let [y 1 x 2] (m2 y x))", "(1 2)");
        s.is("(let [y 1 x 2] (m2 x y))", "(2 1)");
    }

    #[test]
    fn a_keyword_spelled_like_a_parameter_is_not_the_parameter() {
        let mut s = minimal();
        s.run("(defmacro kwm [x] {:x x})");
        s.is("(kwm 5)", "{:x 5}");
    }

    #[test]
    fn a_parameter_named_like_a_function_in_the_template() {
        let mut s = minimal();
        s.run("(defmacro incm [inc] `(inc ~inc))");
        s.is("(incm 5)", "6");
    }

    #[test]
    fn a_parameter_named_like_a_global_the_template_reads() {
        let mut s = minimal();
        s.run("(def y 100)");
        s.run("(defmacro my [y] `(+ ~y y))");
        s.is("(my 1)", "101");
    }

    #[test]
    fn a_local_named_like_a_macro_is_an_ordinary_variable() {
        // Matters once "the value of a macro" becomes an error: a local or
        // a parameter with a macro's name is not the macro.
        let mut s = minimal();
        s.run(MY_OR);
        s.is("(let [my-or 5] (+ my-or 1))", "6");
        s.run("(defn pf [my-or] (+ my-or 1))");
        s.is("(pf 1)", "2");
        s.is("((fn [cond] (* cond 2)) 21)", "42");
        s.is("(my-or false 3)", "3");
    }

    // ---- macroexpand -------------------------------------------------------

    #[test]
    fn macroexpand_shows_the_expansion() {
        let mut s = minimal();
        s.run("(defmacro when3 [c & body] `(if ~c (do ~@body) nil))");
        s.is("(macroexpand '(when3 c a b))", "(if c (do a b) nil)");
        s.is("(macroexpand '(+ 1 2))", "(+ 1 2)");
        s.is("(macroexpand 5)", "5");
        s.run("(defmacro outer [x] `(when3 ~x :yes))");
        s.is("(macroexpand '(outer q))", "(if q (do :yes) nil)");
    }

    // ---- memory ------------------------------------------------------------

    #[test]
    fn repeated_expansion_neither_leaks_into_nor_corrupts_the_arguments() {
        // Arguments are converted to runtime values, handed to the macro
        // function and released afterwards. Cover each ownership shape:
        // returned as is, returned twice, dropped, taken apart.
        let mut s = minimal();
        s.run("(defmacro ret-arg [x] x)");
        s.run("(defmacro both [x] `(list ~x ~x))");
        s.run("(defmacro ignore [x] nil)");
        s.run("(defmacro head [x] (list 'quote (first x)))");
        s.run("(defmacro tail [x] (list 'quote (rest x)))");
        for i in 0..60 {
            s.is(&format!("(ret-arg (list \"a\" {i} [1 2 3]))"), &format!("(a {i} [1 2 3])"));
            s.is(&format!("(both (str \"s\" {i}))"), &format!("(s{i} s{i})"));
            s.is("(ignore (list \"big\" [1 2 3] {:a \"b\"}))", "nil");
            s.is(&format!("(head (h{i} \"x\" [1 2]))"), &format!("h{i}"));
            s.is("(tail (a \"x\" [1 2]))", "(x [1 2])");
        }
        s.alive();
    }

    #[test]
    fn a_global_the_macro_embeds_survives_many_expansions() {
        let mut s = minimal();
        s.run("(def data (list \"a\" [1 2] :k))");
        s.run("(defmacro embed [] (list 'quote data))");
        for _ in 0..50 {
            s.is("(embed)", "(a [1 2] :k)");
        }
        s.is("data", "(a [1 2] :k)");
        s.is("(count data)", "3");
    }
}

/// Tantalisp disagrees with Clojure / Common Lisp here today, and the
/// proposal does not promise a fix. Ignored; see the test plan, "Gaps found".
mod known_gaps {
    use super::*;

    #[test]
    #[ignore = "pre-existing: a parameter named `list` breaks quasiquote, which expands to an unqualified (list …)"]
    fn a_parameter_named_like_a_quasiquote_helper() {
        // Clojure: 6. Becomes easier to hit once parameters are variables.
        let mut s = minimal();
        s.run("(defmacro sum-all [& list] `(+ ~@list))");
        s.is("(sum-all 1 2 3)", "6");
        s.run("(defmacro cat [concat] `(str ~concat \"!\"))");
        s.is("(cat \"a\")", "a!");
    }

    #[test]
    #[ignore = "pre-existing: a caller's local captures a function the template names"]
    fn a_template_symbol_is_not_captured_by_a_callers_local() {
        // Clojure: :global (template symbols are namespace-qualified).
        let mut s = minimal();
        s.run("(defn helper [x] :global)");
        s.run("(defmacro mh [x] `(helper ~x))");
        s.is("(let [helper (fn [x] :local)] (mh 1))", ":global");
    }

    #[test]
    #[ignore = "pre-existing: a local in call position does not shadow a macro"]
    fn a_local_function_shadows_a_macro_in_call_position() {
        // Clojure: :local.
        let mut s = minimal();
        s.run(MY_OR);
        s.is("(let [my-or (fn [a b] :local)] (my-or 1 2))", ":local");
    }

    #[test]
    fn a_quoted_macro_call_is_not_expanded() {
        // Clojure: (my-or 1 2).
        let mut s = minimal();
        s.run(MY_OR);
        s.is("'(my-or 1 2)", "(my-or 1 2)");
        s.run("(defmacro add1 [x] `(+ ~x 1))");
        s.is("(first '(add1 2))", "add1");
    }

    #[test]
    fn unquote_inside_a_template_map() {
        // Clojure: {:a 2}. The proposal's `{:tmp t# :val ~v} example needs this.
        let mut s = minimal();
        s.run("(defmacro ret-map [x] `{:a ~x})");
        s.is("(ret-map 2)", "{:a 2}");
    }
}
