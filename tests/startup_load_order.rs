//! `proposals/startup-cost.md`, "Bulk load, and optimise when used": forms
//! are bound one at a time, in order, with no loading stage. A `defn` typed
//! at the REPL, one in a `require`d file and one in the prelude take the
//! same path.
//!
//! These tests pin the per-form semantics the proposal says a batch would
//! have put at risk:
//!   * a macro call needs the macros and functions above it to be callable;
//!   * `in-ns`, `defprotocol`, `extend-type` and a computed `def` change
//!     what later forms mean;
//!   * when a form fails, the forms before it are defined and the error
//!     names what failed.
//!
//! They also cover the two diagnostic modes that walk the compiler's state
//! on every form (`--debug`, `--print-ir`), which must cope with a form
//! that has no entry function.
//!
//!     cargo test --test startup_load_order -- --test-threads=1

mod startup_support;
use startup_support::{minimal, minimal_debug, minimal_print_ir};

const LIB: &str = "tests.fixtures.startup_lib";

mod guard {
    use super::*;

    // ---- a required file ---------------------------------------------------

    #[test]
    fn a_required_file_evaluates_its_forms_in_order() {
        let mut s = minimal();
        s.run(&format!("(require '[{LIB} :as lib])"));
        s.is("(lib/scale 2)", "20");
        s.is("lib/base", "40"); // computed from the declaration above it
        s.is("lib/from-macro", "42"); // a macro body calling a function and reading a computed global
        s.is("(lib/use-twice 2)", "40");
        s.is("lib/boxed", "7"); // deftype + defprotocol + extend-type, used at load
        s.is("(lib/version)", "2"); // the later definition wins
        s.is("(lib/even-n? 10)", "true");
        s.is("(lib/odd-n? 10)", "false");
    }

    #[test]
    fn functions_from_a_required_file_work_in_every_call_path() {
        let mut s = minimal();
        s.run(&format!("(require '[{LIB} :as lib])"));
        s.is("(map lib/scale '(1 2 3))", "(10 20 30)");
        s.is("(let [f lib/scale] (f 5))", "50");
        s.is("((if true lib/scale lib/scale) 3)", "30");
        s.is("(reduce (fn [acc x] (+ acc (lib/scale x))) 0 '(1 2))", "30");
    }

    #[test]
    fn types_and_protocols_from_a_required_file_can_be_extended_by_the_requirer() {
        let mut s = minimal();
        s.run(&format!("(require '{LIB})"));
        s.is(&format!("({LIB}/open ({LIB}/Box. 3))"), "3");
        // extend-type does not take a namespace-qualified protocol name, so
        // step into the library's namespace to extend it.
        s.run(&format!("(in-ns {LIB})"));
        s.run("(extend-type String Opened (open [s] (count s)))");
        s.run("(in-ns user)");
        s.is(&format!("({LIB}/unbox \"four\")"), "4");
        s.is(&format!("({LIB}/unbox ({LIB}/Box. 9))"), "9");
    }

    #[test]
    fn requiring_twice_does_not_evaluate_the_file_twice() {
        let mut s = minimal();
        s.run(&format!("(require '[{LIB} :as lib])"));
        s.run(&format!("(require '[{LIB} :as lib2])"));
        s.is("(lib2/version)", "2");
        s.is("lib/base", "40");
    }

    #[test]
    fn the_current_namespace_is_restored_after_a_require() {
        let mut s = minimal();
        s.run("(in-ns my.app)");
        s.run(&format!("(require '[{LIB} :as lib])"));
        s.run("(def mine (lib/scale 1))");
        s.is("my.app/mine", "10");
        // A name the file defines is not visible unqualified.
        s.err("(scale 1)");
        s.alive();
    }

    // ---- a file whose third form fails ---------------------------------------

    #[test]
    fn a_failing_form_in_a_file_leaves_the_earlier_forms_defined() {
        let mut s = minimal();
        s.err_has(
            "(require 'tests.fixtures.startup_broken)",
            &["no-such-function-in-broken-fixture"],
        );
        s.is("(tests.fixtures.startup_broken/before)", ":before");
        // The form after the failure was never evaluated.
        s.err("(tests.fixtures.startup_broken/after)");
        s.alive();
    }

    // ---- one source string, many forms ----------------------------------------

    #[test]
    fn a_failing_form_in_a_source_string_leaves_the_earlier_forms_defined() {
        let mut s = minimal();
        s.err_has(
            "(def before (fn [] :before)) (def x (no-such-fn-here 1)) (def after (fn [] :after))",
            &["no-such-fn-here"],
        );
        s.is("(before)", ":before");
        s.err("(after)");
        s.alive();
    }

    #[test]
    fn each_form_sees_the_effects_of_the_ones_before_it() {
        let mut s = minimal();
        s.is(
            "(def scale (fn [x] (* x 10))) \
             (def base (scale 4)) \
             (defmacro plus-base [form] (list '+ form base)) \
             (def r (plus-base 2)) \
             (in-ns elsewhere) \
             (def r 1) \
             (+ r user/r)",
            "43",
        );
    }

    #[test]
    fn a_type_and_its_protocol_declared_and_used_in_one_source_string() {
        let mut s = minimal();
        s.is(
            "(deftype Box [v@Int]) \
             (defprotocol Opened (open [b])) \
             (extend-type Box Opened (open [b] (.v b))) \
             (def unbox (fn [b] (open b))) \
             (unbox (Box. 7))",
            "7",
        );
    }

    #[test]
    fn a_source_string_ending_in_a_declaration_answers_the_function() {
        let mut s = minimal();
        s.is("(def a 1) (def f (fn [x] x))", "#<lambda>");
        s.is("(def g (fn [x] x)) (def b 2)", "2");
        s.is("", ":ok");
    }

    // ---- the diagnostic modes --------------------------------------------------

    #[test]
    fn the_debug_dump_copes_with_declarations() {
        // "The debug dump prints whatever functions there are."
        let mut s = minimal_debug();
        s.is("(def f (fn [x] (+ x 1)))", "#<lambda>");
        s.is("(f 1)", "2");
        s.run("(defmacro m [x] `(f ~x))");
        s.is("(m 2)", "3");
        s.run("(deftype P [x@Int])");
        s.run("(defprotocol Len (len [x]))");
        s.run("(extend-type P Len (len [p] (.x p)))");
        s.is("(len (P. 5))", "5");
        s.run("(def f (fn [x] (+ x 100)))");
        s.is("(f 1)", "101");
    }

    #[test]
    fn the_print_ir_pre_pass_does_not_bind_or_declare_twice() {
        // The pre-pass lowers each source string once as a dry run. With
        // declarations kept as pending binds, a dry run must not leave a
        // bind behind for the real run to apply a second time.
        let mut s = minimal_print_ir();
        s.is("(def f (fn [x] (+ x 1)))", "#<lambda>");
        s.is("(f 1)", "2");
        s.run("(def f (fn [x] (+ x 100)))");
        s.is("(f 1)", "101");
        s.run("(defmacro m [x] `(f ~x))");
        s.is("(m 2)", "102");
        s.is("(def a (fn [] 1)) (def b (fn [] 2)) (+ (a) (b))", "3");
        s.is("(map f '(1 2))", "(101 102)");
    }
}
