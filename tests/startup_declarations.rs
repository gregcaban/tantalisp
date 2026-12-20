//! Change 3 of `proposals/startup-cost.md`: a top-level form that only
//! declares (a `def` of a `fn`, `deftype`, `defprotocol`, `extend-type`,
//! `defmacro`, `in-ns`) builds no entry function. The driver binds the
//! function to its symbol directly.
//!
//! The change has no intended effect on what a program prints, so this file
//! is almost entirely `guard`: each test pins one property of a definition
//! that used to be carried by the three instructions the change removes
//! (`make_closure`, `store_global`, `return`) and by the module they were
//! compiled in.
//!
//! The delicate parts:
//!   * the bind step registers arity and variadic packing itself, so the
//!     FIRST call of a declared function through every call path matters;
//!   * `closure_targets` is no longer learned from a `MakeClosure`
//!     instruction, so a declared function used as a VALUE matters;
//!   * anything that is not a pure declaration must keep its entry function.
//!
//!     cargo test --test startup_declarations -- --test-threads=1

mod startup_support;
use startup_support::minimal;

/// What the proposal introduces. Fails on `feat/atoms`.
mod new_behaviour {
    use super::*;

    #[test]
    fn a_definition_that_cannot_type_check_does_not_poison_the_session() {
        // "Nothing is compiled for a function nobody calls, and a
        // declaration leaves no pending clone for an unrelated later module
        // to pick up." Today the clone minted at definition fails, and every
        // later form — even (+ 40 2) — fails with it.
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(defnative free [p@Ptr] Void)");
        // x cannot be both a pointer and a float. Whether the definition
        // itself reports that is open question Q6; either way the session
        // must go on.
        let _ = s.try_eval("(def contra (fn [x] (do (free x) (cos x))))");
        s.alive();
        s.run("(def fine (fn [x] (cos x)))");
        s.is("(fine 0.0)", "1.0");
    }
}

/// Semantics that hold today and must survive the change.
mod guard {
    use super::*;

    // ---- what a declaration answers ---------------------------------------

    #[test]
    fn each_declaring_form_answers_what_it_answers_today() {
        let mut s = minimal();
        s.is("(def f (fn [x] x))", "#<lambda>");
        s.is("(defn g [x] x)", "#<lambda>");
        s.is("(defmacro m [x] x)", "()");
        s.is("(deftype P [x@Int y@Int])", "#<lambda>");
        s.is("(defprotocol Len (len [x]))", "nil");
        s.is("(extend-type String Len (len [s] 1))", "nil");
        s.is("(in-ns other)", "nil");
    }

    #[test]
    fn forms_that_compute_still_answer_their_value() {
        let mut s = minimal();
        s.is("(def x 5)", "5");
        s.is("(def y (+ 1 2))", "3");
        s.is("(def s (str \"a\" \"b\"))", "ab");
        s.is("(def l (list 1 2))", "(1 2)");
        s.is("(fn [x] x)", "#<lambda>");
        s.is("((fn [x] x) 5)", "5");
    }

    #[test]
    fn a_bare_literal_is_still_evaluated() {
        // The spike's pattern match swallowed a bare '() typed as a form.
        let mut s = minimal();
        s.is("'()", "()");
        s.is("(quote ())", "()");
        s.is("nil", "nil");
        s.is("(do)", "nil");
        s.is("5", "5");
        s.is("\"s\"", "s");
        s.is(":k", ":k");
        s.is("[]", "[]");
        s.is("true", "true");
    }

    #[test]
    fn a_declared_function_prints_as_a_function() {
        let mut s = minimal();
        s.run("(def f (fn [x] x))");
        s.is("f", "#<lambda>");
        s.is("(fn? f)", "true");
        s.is("(= f f)", "true");
        s.is("[f f]", "[#<lambda> #<lambda>]");
    }

    // ---- the first call, through every call path --------------------------

    #[test]
    fn first_call_is_a_direct_call() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.is("(f 1)", "2");
    }

    #[test]
    fn first_call_is_through_map() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.is("(map f '(1 2 3))", "(2 3 4)");
        s.is("(f 10)", "11");
    }

    #[test]
    fn first_call_is_through_a_local_alias() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.is("(let [g f] (g 5))", "6");
    }

    #[test]
    fn first_call_is_through_a_collection() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.run("(def fs [f f])");
        s.is("((first fs) 9)", "10");
        s.is("((get {:op f} :op) 1)", "2");
    }

    #[test]
    fn first_call_is_through_a_branch() {
        let mut s = minimal();
        s.run("(def f (fn [x] :f))");
        s.run("(def g (fn [x] :g))");
        s.is("((if true f g) 7)", ":f");
        s.is("((if false f g) 7)", ":g");
    }

    #[test]
    fn first_call_is_as_an_argument_to_a_user_function() {
        let mut s = minimal();
        s.run("(def f (fn [x] (* x 2)))");
        s.run("(def twice (fn [h x] (h (h x))))");
        s.is("(twice f 3)", "12");
    }

    #[test]
    fn first_call_is_on_a_function_returned_by_another() {
        let mut s = minimal();
        s.run("(def f (fn [x] (* x 2)))");
        s.run("(def get-f (fn [] f))");
        s.is("((get-f) 21)", "42");
    }

    #[test]
    fn first_call_is_through_an_atom() {
        let mut s = minimal();
        s.run("(def f (fn [x] (* x 2)))");
        s.run("(def cell (atom f))");
        s.is("((deref cell) 4)", "8");
    }

    #[test]
    fn first_call_is_through_reduce_and_filter() {
        let mut s = minimal();
        s.run("(def add (fn [a b] (+ a b)))");
        s.is("(reduce add 0 '(1 2 3 4))", "10");
        s.run("(def big? (fn [x] (> x 2)))");
        s.is("(filter big? '(1 2 3 4))", "(3 4)");
    }

    // ---- arity and variadic packing, registered by the bind step ----------

    #[test]
    fn a_variadic_function_first_called_dynamically() {
        let mut s = minimal();
        s.run("(def v (fn [a & r] (count r)))");
        s.is("(map v '(1 2 3))", "(0 0 0)");
        s.is("(v 1)", "0");
        s.is("(v 1 2 3)", "2");
    }

    #[test]
    fn a_variadic_function_first_called_directly() {
        let mut s = minimal();
        s.run("(def v (fn [a & r] (list a r)))");
        s.is("(v 1 2 3)", "(1 (2 3))");
        s.is("(v 1)", "(1 ())");
        s.is("(map v '(7))", "((7 ()))");
    }

    #[test]
    fn a_rest_only_function() {
        let mut s = minimal();
        s.run("(def all (fn [& r] r))");
        s.is("(all)", "()");
        s.is("(all 1 \"a\" :k)", "(1 a :k)");
        s.is("((if true all all) 1 2)", "(1 2)");
    }

    #[test]
    fn a_zero_arity_function() {
        let mut s = minimal();
        s.run("(def k (fn [] :k))");
        s.is("(k)", ":k");
        s.is("((let [g k] g))", ":k");
    }

    #[test]
    fn a_wrong_argument_count_is_an_error_on_the_first_call() {
        let mut s = minimal();
        s.run("(def two (fn [x y] (* x y)))");
        s.err_has("(two 1)", &["2", "1"]);
        s.is("(two 3 4)", "12");
        s.run("(def one (fn [x] x))");
        s.err("(one 1 2)");
        s.alive();
    }

    #[test]
    fn a_wrong_argument_count_through_a_dynamic_first_call_is_an_error() {
        let mut s = minimal();
        s.run("(def two (fn [x y] (* x y)))");
        s.err("(map two '(1 2))");
        s.alive();
        s.is("(two 3 4)", "12");
    }

    // ---- redefinition ("wants a test") --------------------------------------

    #[test]
    fn redefining_a_function_replaces_it() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.is("(f 1)", "2");
        s.run("(def f (fn [x] (+ x 100)))");
        s.is("(f 1)", "101");
        s.is("(map f '(1))", "(101)");
    }

    #[test]
    fn redefining_with_a_different_arity() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.is("(f 1)", "2");
        s.run("(def f (fn [x y] (* x y)))");
        s.is("(f 3 4)", "12");
        s.err("(f 1)");
        s.run("(def f (fn [& r] (count r)))");
        s.is("(f)", "0");
        s.is("(f 1 2 3)", "3");
    }

    #[test]
    fn redefining_with_a_different_return_type() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.is("(f 1)", "2");
        s.run("(def f (fn [x] (str x \"!\")))");
        s.is("(f 1)", "1!");
        s.run("(def f (fn [x] (list x x)))");
        s.is("(f 1)", "(1 1)");
        s.run("(def f (fn [x] 1.5))");
        s.is("(f 1)", "1.5");
    }

    #[test]
    fn redefining_before_the_first_call() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.run("(def f (fn [x] (str x \"!\")))");
        s.is("(f 1)", "1!");
    }

    #[test]
    fn a_function_can_become_a_value_and_a_function_again() {
        let mut s = minimal();
        s.run("(def f (fn [x] (+ x 1)))");
        s.is("(f 1)", "2");
        s.is("(def f 5)", "5");
        s.is("f", "5");
        s.err("(f 1)");
        s.run("(def f (fn [] :again))");
        s.is("(f)", ":again");
        s.run("(def n 5)");
        s.run("(def n (fn [] :now-a-fn))");
        s.is("(n)", ":now-a-fn");
    }

    #[test]
    fn a_caller_defined_before_a_redefinition_and_first_called_after_it() {
        let mut s = minimal();
        s.run("(defn h [] 1)");
        s.run("(defn g [] (h))");
        s.run("(defn h [] \"s\")");
        s.is("(g)", "s");
        s.is("(h)", "s");
    }

    #[test]
    fn a_caller_defined_after_a_redefinition_sees_the_new_function() {
        let mut s = minimal();
        s.run("(defn h [x] 1)");
        s.run("(defn g1 [x] (h x))");
        s.is("(g1 0)", "1");
        s.run("(defn h [x] \"s\")");
        s.run("(defn g2 [x] (h x))");
        s.is("(g2 0)", "s");
        s.is("(h 0)", "s");
    }

    #[test]
    fn a_recursive_function_redefined_calls_its_new_self() {
        let mut s = minimal();
        s.run("(def cnt (fn [n] (if (< n 1) 0 (+ 1 (cnt (- n 1))))))");
        s.is("(cnt 5)", "5");
        s.run("(def cnt (fn [n] (if (< n 1) 0 (+ 10 (cnt (- n 1))))))");
        s.is("(cnt 5)", "50");
    }

    #[test]
    fn an_alias_keeps_the_function_it_was_given() {
        let mut s = minimal();
        s.run("(def f (fn [x] :old))");
        s.run("(def alias f)");
        s.run("(def f (fn [x] :new))");
        s.is("(alias 1)", ":old");
        s.is("(f 1)", ":new");
    }

    #[test]
    fn redefining_many_times_releases_cleanly() {
        let mut s = minimal();
        for i in 0..150 {
            s.run(&format!("(def f (fn [x] (+ x {i})))"));
            if i % 10 == 0 {
                s.is("(f 1)", &(i + 1).to_string());
            }
        }
        s.is("(f 1)", "150");
        s.alive();
    }

    #[test]
    fn redefining_a_prelude_function_in_the_user_namespace() {
        let mut s = minimal();
        s.is("(inc 1)", "2");
        s.run("(defn inc [x] (+ x 100))");
        s.is("(inc 1)", "101");
        s.is("(map inc '(1 2))", "(101 102)");
    }

    // ---- what is NOT a pure declaration keeps working -----------------------

    #[test]
    fn a_def_of_a_closure_over_a_local() {
        let mut s = minimal();
        s.run("(def add5 (let [n 5] (fn [x] (+ x n))))");
        s.is("(add5 1)", "6");
        s.run("(def counter (let [c (atom 0)] (fn [] (swap! c inc))))");
        s.is("(counter)", "1");
        s.is("(counter)", "2");
        s.is("(counter)", "3");
    }

    #[test]
    fn a_def_of_a_conditionally_chosen_function() {
        let mut s = minimal();
        s.run("(def pick (if true (fn [x] :a) (fn [x] :b)))");
        s.is("(pick 0)", ":a");
        s.run("(def flag false)");
        s.run("(def pick2 (if flag (fn [x] :a) (fn [x] :b)))");
        s.is("(pick2 0)", ":b");
    }

    #[test]
    fn a_def_of_a_function_made_by_a_function() {
        let mut s = minimal();
        s.run("(def compose (fn [f g] (fn [x] (f (g x)))))");
        s.run("(def dbl (fn [x] (* 2 x)))");
        s.run("(def quad (compose dbl dbl))");
        s.is("(quad 3)", "12");
        s.is("((compose dbl dbl) 3)", "12");
    }

    #[test]
    fn a_do_of_several_definitions() {
        let mut s = minimal();
        s.run("(do (def a1 (fn [] 1)) (def b1 (fn [] 2)))");
        s.is("(+ (a1) (b1))", "3");
        s.is("(do (def a2 (fn [] 10)) (a2))", "10");
        s.is("(do (def a3 (fn [x] x)) (def v3 7) (a3 v3))", "7");
    }

    #[test]
    fn a_definition_nested_in_a_function_body() {
        let mut s = minimal();
        s.run("(def install (fn [] (def installed (fn [x] (* x 3)))))");
        s.run("(install)");
        s.is("(installed 4)", "12");
    }

    #[test]
    fn a_function_literal_called_in_place() {
        let mut s = minimal();
        s.is("((fn [x y] (+ x y)) 1 2)", "3");
        s.is("(map (fn [x] (* x x)) '(1 2 3))", "(1 4 9)");
        s.is("(let [f (fn [x] (+ x 1))] (f (f 1)))", "3");
    }

    // ---- several definitions in one source string ---------------------------

    #[test]
    fn definitions_and_uses_in_one_source_string() {
        let mut s = minimal();
        s.is("(def a (fn [x] (+ x 1))) (def b (fn [x] (a (a x)))) (b 1)", "3");
        s.is("(defn c [x] (b x)) (defn d [x] (c x)) (d 10)", "12");
    }

    #[test]
    fn many_declarations_then_one_computation() {
        let mut s = minimal();
        let defs: String = (0..80).map(|i| format!("(def f{i} (fn [x] (+ x {i})))")).collect();
        s.run(&defs);
        let calls: Vec<String> = (0..80).map(|i| format!("(f{i} 0)")).collect();
        s.is(&format!("(+ {})", calls.join(" ")), "3160");
        // …and one at a time, each its own form.
        for i in (0..80).step_by(7) {
            s.is(&format!("(f{i} 1000)"), &(1000 + i).to_string());
        }
    }

    #[test]
    fn a_function_defined_long_before_its_first_call() {
        let mut s = minimal();
        s.run("(def early (fn [x] (str \"early:\" x)))");
        for i in 0..40 {
            s.run(&format!("(def filler{i} (fn [x] (+ x {i})))"));
            s.is(&format!("(filler{i} 1)"), &(i + 1).to_string());
        }
        s.is("(early 1)", "early:1");
        s.is("(early \"s\")", "early:s");
    }

    // ---- recursion and forward references -----------------------------------

    #[test]
    fn a_declared_function_can_call_itself() {
        let mut s = minimal();
        s.run("(def fact (fn [n] (if (< n 2) 1 (* n (fact (- n 1))))))");
        s.is("(fact 10)", "3628800");
        s.run("(def fib (fn [n] (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2))))))");
        s.is("(fib 20)", "6765");
    }

    #[test]
    fn mutually_recursive_declarations() {
        let mut s = minimal();
        s.run("(def ev? (fn [n] (if (= n 0) true (od? (- n 1)))))");
        s.run("(def od? (fn [n] (if (= n 0) false (ev? (- n 1)))))");
        s.is("(ev? 10)", "true");
        s.is("(od? 7)", "true");
        s.is("(ev? 7)", "false");
    }

    #[test]
    fn a_function_calling_one_defined_later() {
        let mut s = minimal();
        s.run("(def user (fn [x] (helper-later x)))");
        s.run("(def helper-later (fn [x] (* x 3)))");
        s.is("(user 2)", "6");
    }

    // ---- a failed form leaves nothing behind --------------------------------

    #[test]
    fn a_function_using_an_undefined_name_fails_when_called_not_before() {
        let mut s = minimal();
        s.run("(def undef-user (fn [] (nosuch-fn-xyz)))");
        s.run("(def after (fn [] 1))");
        s.err_has("(undef-user)", &["nosuch-fn-xyz"]);
        s.is("(after)", "1");
        s.alive();
    }

    #[test]
    fn a_form_that_fails_to_lower_binds_nothing() {
        // A pending bind must not survive the failure of its own form and
        // be applied by the next one.
        let mut s = minimal();
        s.err("(def broken (fn [x] (let [y] y)))");
        s.err("broken");
        s.run("(def ok (fn [x] x))");
        s.is("(ok 1)", "1");
        s.err("broken");
        s.alive();
    }

    #[test]
    fn a_failing_do_does_not_lose_or_misapply_later_definitions() {
        let mut s = minimal();
        s.err("(do (def a (fn [] 1)) (nosuch-fn-xyz))");
        s.run("(def b (fn [] 2))");
        s.is("(b)", "2");
        s.alive();
    }

    #[test]
    fn a_body_type_error_is_reported_at_the_call_and_the_session_survives() {
        let mut s = minimal();
        s.run("(def bad (fn [x] (+ x \"a\")))");
        s.err("(bad 1)");
        s.alive();
        s.err("(bad 1)");
        s.run("(def bad (fn [x] (+ x 1)))");
        s.is("(bad 1)", "2");
    }

    #[test]
    fn an_annotated_parameter_is_still_checked() {
        let mut s = minimal();
        s.run("(def typed (fn [x@Int] (+ x 1)))");
        s.is("(typed 1)", "2");
        s.err_has("(typed \"s\")", &["Int", "String"]);
        s.is("(typed 2)", "3");
    }

    // ---- deftype, defprotocol, extend-type ----------------------------------

    #[test]
    fn a_deftype_constructor_and_its_fields() {
        let mut s = minimal();
        s.run("(deftype P [x@Int y@Int])");
        s.run("(def p (P. 1 2))");
        s.is("(.x p)", "1");
        s.is("(.y p)", "2");
        s.is("p", "#P{:x 1 :y 2}");
        s.is("(count p)", "2");
        s.is("(map (fn [n] (.y (P. n (* n 2)))) '(1 2))", "(2 4)");
        s.run("(deftype Q [a])");
        s.is("(Q. 5)", "#Q{:a 5}");
        s.is("(.a (Q. \"s\"))", "s");
    }

    #[test]
    fn a_deftype_first_constructed_inside_a_function() {
        let mut s = minimal();
        s.run("(deftype P [x@Int y@Int])");
        s.run("(defn mk [n] (P. n n))");
        s.is("(.x (mk 4))", "4");
        s.is("(map (fn [p] (.y p)) (map mk '(1 2 3)))", "(1 2 3)");
    }

    #[test]
    fn a_protocol_method_with_no_implementation_is_an_error() {
        let mut s = minimal();
        s.run("(defprotocol Len (len [x]))");
        s.err_has("(len \"abc\")", &["len", "String"]);
        s.alive();
        s.run("(extend-type String Len (len [s] 1))");
        s.is("(len \"abc\")", "1");
    }

    #[test]
    fn a_protocol_extended_one_type_at_a_time() {
        let mut s = minimal();
        s.run("(defprotocol Len (len [x]))");
        s.run("(defn uselen [x] (len x))");
        s.run("(extend-type String Len (len [s] 1))");
        s.is("(uselen \"a\")", "1");
        s.run("(extend-type Int Len (len [i] 2))");
        s.is("(uselen 5)", "2");
        s.is("(len 5)", "2");
        s.run("(deftype P [x@Int y@Int])");
        s.run("(extend-type P Len (len [p] (+ (.x p) (.y p))))");
        s.is("(uselen (P. 1 2))", "3");
        s.is("(map len (list \"a\" 5 (P. 3 4)))", "(1 2 7)");
        s.is("(uselen \"still\")", "1");
    }

    #[test]
    fn a_protocol_method_used_as_a_value() {
        let mut s = minimal();
        s.run("(defprotocol Len (len [x]))");
        s.run("(extend-type String Len (len [s] 1))");
        s.run("(extend-type Int Len (len [i] 2))");
        s.is("(map len (list \"a\" 5))", "(1 2)");
        s.is("(let [f len] (f 5))", "2");
    }

    #[test]
    fn a_protocol_with_several_methods() {
        let mut s = minimal();
        s.run("(defprotocol Two (one [x]) (two [x y]))");
        s.run("(extend-type Int Two (one [x] (+ x 1)) (two [x y] (+ x y)))");
        s.is("(one 1)", "2");
        s.is("(two 1 2)", "3");
        s.run("(extend-type String Two (one [x] (str x \"1\")) (two [x y] (str x y)))");
        s.is("(one \"a\")", "a1");
        s.is("(two \"a\" \"b\")", "ab");
        s.is("(one 1)", "2");
    }

    #[test]
    fn overriding_an_implementation_takes_effect_for_new_calls() {
        let mut s = minimal();
        s.run("(defprotocol Len (len [x]))");
        s.run("(extend-type String Len (len [s] 1))");
        s.is("(len \"abc\")", "1");
        s.run("(extend-type String Len (len [s] 99))");
        s.is("(len \"abc\")", "99");
        s.run("(defn uselen-after [x] (len x))");
        s.is("(uselen-after \"abc\")", "99");
    }

    #[test]
    fn extending_a_core_protocol_for_a_record() {
        let mut s = minimal();
        s.run("(deftype P [x@Int y@Int])");
        s.is("(P. 1 2)", "#P{:x 1 :y 2}");
        s.run("(extend-type P Show (show [p] \"P!\"))");
        s.is("(P. 1 2)", "P!");
        s.is("(str (P. 1 2))", "P!");
    }

    // ---- namespaces ----------------------------------------------------------

    #[test]
    fn a_declaration_binds_in_the_namespace_it_was_made_in() {
        let mut s = minimal();
        s.run("(in-ns a)");
        s.run("(def f (fn [] :a))");
        s.run("(in-ns b)");
        s.run("(def f (fn [] :b))");
        s.is("(f)", ":b");
        s.is("(a/f)", ":a");
        s.run("(in-ns a)");
        s.is("(f)", ":a");
        s.is("(b/f)", ":b");
    }

    #[test]
    fn in_ns_and_declarations_in_one_source_string() {
        let mut s = minimal();
        s.is("(in-ns one) (def f (fn [] 1)) (in-ns two) (def f (fn [] 2)) (+ (one/f) (f))", "3");
    }
}

/// Tantalisp disagrees with Clojure / Common Lisp here today, and the
/// proposal does not promise a fix. Ignored; see the test plan, "Gaps found".
mod known_gaps {
    use super::*;

    #[test]
    #[ignore = "pre-existing: an already-compiled caller keeps calling the old definition"]
    fn a_compiled_caller_sees_a_redefined_callee() {
        // Clojure: 2. Today (g 1) stays 1.
        let mut s = minimal();
        s.run("(defn h [x] 1)");
        s.run("(defn g [x] (h x))");
        s.is("(g 1)", "1");
        s.run("(defn h [x] 2)");
        s.is("(g 1)", "2");
    }

    #[test]
    #[ignore = "pre-existing: an already-compiled caller keeps the overridden protocol implementation"]
    fn a_compiled_caller_sees_an_overridden_implementation() {
        let mut s = minimal();
        s.run("(defprotocol Len (len [x]))");
        s.run("(extend-type String Len (len [s] 1))");
        s.run("(defn uselen [x] (len x))");
        s.is("(uselen \"abc\")", "1");
        s.run("(extend-type String Len (len [s] 99))");
        s.is("(uselen \"abc\")", "99");
    }
}
