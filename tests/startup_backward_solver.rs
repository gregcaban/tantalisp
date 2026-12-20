//! Change 5 of `proposals/startup-cost.md`: the backward solver runs once
//! per function, records its answer, and mints no clone. A function gets
//! its first specialisation at its first call.
//!
//! `fn-type` is the language-level window onto this: `(fn-type f)` answers a
//! map with `:specializations`, `:original`, `:impls` and `:name`.
//!
//!     cargo test --test startup_backward_solver -- --test-threads=1

mod startup_support;
use startup_support::{minimal, Session};

fn spec_count(s: &mut Session, f: &str) -> String {
    s.run(&format!("(count (get (fn-type {f}) :specializations))"))
}

/// What the proposal introduces. Every test here fails on `feat/atoms`.
mod new_behaviour {
    use super::*;

    #[test]
    fn an_uncalled_function_pinned_by_a_native_has_no_specialisation() {
        // Today: one Float specialisation exists as soon as deg is defined.
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def deg (fn [x] (* (cos x) 57.3)))");
        assert_eq!(spec_count(&mut s, "deg"), "0");
    }

    #[test]
    fn fn_type_still_reports_the_implied_parameter_type_before_any_call() {
        // "fn-type on an uncalled function still answers with the parameter
        // types the body implies, from the stored solver answer. It lists
        // no specialisation." The answer is under `:implied-params`: one
        // type name per parameter, nil when the body does not pin them all.
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def deg (fn [x] (* (cos x) 57.3)))");
        assert_eq!(spec_count(&mut s, "deg"), "0");
        s.is("(get (fn-type deg) :implied-params)", "[Float]");
        s.run("(def open (fn [xs] (first xs)))");
        s.is("(get (fn-type open) :implied-params)", "nil");
        s.is("(deg 0.0)", "57.3");
        s.is("(get (fn-type deg) :implied-params)", "[Float]");
    }

    #[test]
    fn the_first_call_creates_the_specialisation() {
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def deg (fn [x] (* (cos x) 57.3)))");
        assert_eq!(spec_count(&mut s, "deg"), "0");
        s.is("(deg 0.0)", "57.3");
        assert_eq!(spec_count(&mut s, "deg"), "1");
        s.is("(get (first (get (first (get (fn-type deg) :specializations)) :params)) :type)", "Float");
        s.is("(get (first (get (first (get (fn-type deg) :specializations)) :params)) :rep)", ":Native");
    }

    #[test]
    fn an_uncalled_function_with_a_protocol_bound_has_no_specialisation() {
        let mut s = minimal();
        s.run("(def sq (fn [s@(Seq Int)] (first s)))");
        assert_eq!(spec_count(&mut s, "sq"), "0");
        s.is("(sq (list 1 2))", "1");
    }

    #[test]
    fn specialisations_are_one_per_distinct_call_not_one_extra() {
        // Today there are four: the one minted at definition plus three.
        let mut s = minimal();
        s.run("(def sq (fn [s@(Seq Int)] (first s)))");
        s.is("(sq (list 1 2))", "1");
        s.is("(sq \"ab\")", "\\a");
        s.is("(sq [7 8])", "7");
        assert_eq!(spec_count(&mut s, "sq"), "3");
    }

    #[test]
    fn a_wrapper_over_a_pointer_native_has_no_specialisation_until_called() {
        let mut s = minimal();
        s.run("(defnative free [p@Ptr] Void)");
        s.run("(def release (fn [p] (free p)))");
        assert_eq!(spec_count(&mut s, "release"), "0");
        s.is("(get (fn-type release) :implied-params)", "[CPtr]");
    }

    #[test]
    fn defining_a_function_compiles_nothing_that_can_fail_later() {
        // Today the clone minted at definition fails to compile, and takes
        // every later form with it.
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(defnative free [p@Ptr] Void)");
        let _ = s.try_eval("(def contra (fn [x] (do (free x) (cos x))))");
        s.is("(+ 1 2)", "3");
        s.run("(def viaint (fn [x] (cos x)))");
        s.is("(viaint 0.0)", "1.0");
    }
}

/// Semantics that hold today and must survive the change.
mod guard {
    use super::*;

    // ---- the first call decides the first specialisation -------------------

    #[test]
    fn a_function_the_solver_pinned_works_when_first_called() {
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def deg (fn [x] (* (cos x) 57.3)))");
        s.is("(deg 0.0)", "57.3");
        s.is("(deg 0.0)", "57.3");
    }

    #[test]
    fn a_pinned_function_first_called_with_a_convertible_type() {
        // The solver says Float; the first caller passes an Int.
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def viaint (fn [x] (cos x)))");
        s.is("(viaint 0)", "1.0");
        s.is("(viaint 0.0)", "1.0");
    }

    #[test]
    fn a_pinned_function_first_called_dynamically() {
        // No static argument types at the call: the stored answer or the
        // argument tags must key the clone.
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def scale (fn [x] (* (cos x) 2.0)))");
        s.is("(map scale '(0.0 0.0))", "(2.0 2.0)");
        s.is("(scale 0.0)", "2.0");
    }

    #[test]
    fn a_pinned_function_first_called_through_a_local_or_a_collection() {
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def a (fn [x] (* (cos x) 2.0)))");
        s.is("(let [g a] (g 0.0))", "2.0");
        s.run("(def b (fn [x] (* (cos x) 3.0)))");
        s.is("((first [b]) 0.0)", "3.0");
        s.run("(def c (fn [x] (* (cos x) 4.0)))");
        s.run("(def apply1 (fn [f x] (f x)))");
        s.is("(apply1 c 0.0)", "4.0");
    }

    #[test]
    fn a_pinned_function_called_with_the_wrong_type_is_an_error() {
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def deg (fn [x] (* (cos x) 57.3)))");
        s.err("(deg \"s\")");
        s.is("(deg 0.0)", "57.3");
        s.alive();
    }

    #[test]
    fn a_numeric_function_first_called_with_a_float() {
        // `+` makes x a number, not an Int.
        let mut s = minimal();
        s.run("(def inc2 (fn [x] (+ x 1)))");
        s.is("(inc2 1.5)", "2.5");
        s.is("(inc2 1)", "2");
        assert_eq!(spec_count(&mut s, "inc2"), "2");
    }

    #[test]
    fn an_unpinned_function_has_no_specialisation_until_called() {
        let mut s = minimal();
        s.run("(def inc2 (fn [x] (+ x 1)))");
        assert_eq!(spec_count(&mut s, "inc2"), "0");
        s.run("(def idf (fn [x] x))");
        assert_eq!(spec_count(&mut s, "idf"), "0");
        s.is("(idf 1)", "1");
        assert_eq!(spec_count(&mut s, "idf"), "1");
        s.is("(idf \"s\")", "s");
        assert_eq!(spec_count(&mut s, "idf"), "2");
    }

    // ---- the protocol-bounded generic clone ---------------------------------

    #[test]
    fn a_protocol_bounded_parameter_accepts_every_implementing_type() {
        // "That is how the protocol-bounded generic clone, minted only by
        // this pass today, comes to exist … this path wants its own test."
        let mut s = minimal();
        s.run("(def f (fn [s@(Seq Int)] (first s)))");
        s.is("(f (list 1 2))", "1");
        s.is("(f \"ab\")", "\\a");
        s.is("(f [7 8])", "7");
        s.is("(f (list 3))", "3");
    }

    #[test]
    fn a_protocol_bounded_function_first_called_dynamically() {
        // The call's argument types are not concrete: the stored
        // parameter types are what can key the clone.
        let mut s = minimal();
        s.run("(def f (fn [s@(Seq Int)] (first s)))");
        s.is("(map f (list (list 1 2) (list 3 4)))", "(1 3)");
        s.run("(def g (fn [s@(Seq Int)] (first s)))");
        s.run("(def call-it (fn [h x] (h x)))");
        s.is("(call-it g (list 9 8))", "9");
        s.is("(call-it g [5 6])", "5");
    }

    #[test]
    fn a_protocol_bounded_function_called_from_an_unannotated_caller() {
        let mut s = minimal();
        s.run("(def f (fn [s@(Seq Int)] (first s)))");
        s.run("(def via (fn [x] (f x)))");
        s.is("(via (list 4 5))", "4");
        s.is("(via [6])", "6");
    }

    #[test]
    fn a_method_of_another_protocol_on_a_bounded_parameter() {
        let mut s = minimal();
        s.run("(def nthf (fn [s@(Seq Int)] (nth s 0)))");
        s.is("(nthf (list 5 6))", "5");
        s.is("(nthf [7 8])", "7");
    }

    // ---- "once" means once per definition ------------------------------------

    #[test]
    fn a_redefined_function_is_solved_again() {
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def redef (fn [x] (cos x)))");
        s.run("(def redef (fn [x] (str x \"a\")))");
        s.is("(redef \"b\")", "ba");
        assert_eq!(spec_count(&mut s, "redef"), "1");
        s.run("(def redef (fn [x] (cos x)))");
        s.is("(redef 0.0)", "1.0");
    }

    #[test]
    fn a_redefined_function_after_its_old_version_was_called() {
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def f (fn [x] (cos x)))");
        s.is("(f 0.0)", "1.0");
        s.run("(def f (fn [x] (str x \"!\")))");
        s.is("(f 0.0)", "0.0!");
        s.is("(f \"s\")", "s!");
    }

    // ---- facts declared after the function -----------------------------------

    #[test]
    fn a_function_whose_callee_is_defined_later() {
        let mut s = minimal();
        s.run("(def later-user (fn [x] (* 2.0 (sin2 x))))");
        s.run("(defnative sin [x@F64] F64)");
        s.run("(def sin2 (fn [x] (sin x)))");
        s.is("(later-user 0.0)", "0.0");
    }

    #[test]
    fn a_native_declared_between_two_functions_that_use_the_same_shape() {
        let mut s = minimal();
        s.run("(def before (fn [x] (+ x 1.0)))");
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def after (fn [x] (+ (cos x) 1.0)))");
        s.is("(before 1)", "2.0");
        s.is("(after 0.0)", "2.0");
        s.is("(before 1.5)", "2.5");
    }

    // ---- errors found at the first call ---------------------------------------

    #[test]
    fn a_type_error_in_a_pinned_body_is_reported_by_the_first_call() {
        // "A type error in a body that the old pass found by analysing the
        // clone at definition is now found at the first call." Today this
        // one is reported at the call already.
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def badn (fn [x] (+ (cos x) \"a\")))");
        s.err("(badn 0.0)");
        s.alive();
        s.err("(badn 0.0)");
    }

    #[test]
    fn an_annotated_parameter_rejects_the_wrong_type_on_the_first_call() {
        let mut s = minimal();
        s.run("(def typed (fn [x@Int] (+ x 1)))");
        s.err_has("(typed \"s\")", &["Int", "String"]);
        s.is("(typed 1)", "2");
    }

    // ---- fn-type after calls ----------------------------------------------------

    #[test]
    fn fn_type_lists_one_specialisation_per_distinct_argument_type() {
        let mut s = minimal();
        s.run("(def poly (fn [x] (+ x 1)))");
        s.is("(poly 1)", "2");
        s.is("(poly 2)", "3");
        assert_eq!(spec_count(&mut s, "poly"), "1");
        s.is("(poly 1.5)", "2.5");
        assert_eq!(spec_count(&mut s, "poly"), "2");
        s.is("(get (fn-type poly) :name)", ":poly");
    }

    #[test]
    fn fn_type_of_a_higher_order_function() {
        let mut s = minimal();
        s.run("(def twice (fn [f x] (f (f x))))");
        s.is("(twice (fn [x] (+ x 1)) 5)", "7");
        s.is("(twice (fn [x] (str x \"a\")) \"b\")", "baa");
        assert_eq!(spec_count(&mut s, "twice"), "2");
    }

    #[test]
    fn fn_type_on_a_function_first_called_dynamically() {
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        s.run("(def scale (fn [x] (* (cos x) 2.0)))");
        s.is("(map scale '(0.0 0.0))", "(2.0 2.0)");
        assert_eq!(spec_count(&mut s, "scale"), "1");
    }

    // ---- many uncalled functions ------------------------------------------------

    #[test]
    fn many_uncalled_pinned_functions_do_not_disturb_later_forms() {
        // The pass visited every specialisation-less original on every
        // form. Define many, never call most, keep evaluating.
        let mut s = minimal();
        s.run("(defnative cos [x@F64] F64)");
        for i in 0..40 {
            s.run(&format!("(def pinned{i} (fn [x] (* (cos x) {i}.5)))"));
            s.run(&format!("(def open{i} (fn [xs] (first xs)))"));
            s.is(&format!("(+ {i} 1)"), &(i + 1).to_string());
        }
        s.is("(pinned3 0.0)", "3.5");
        s.is("(pinned39 0.0)", "39.5");
        s.is("(open7 (list :a))", ":a");
        s.is("(open7 [1])", "1");
    }
}
