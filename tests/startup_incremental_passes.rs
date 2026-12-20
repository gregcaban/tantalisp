//! Changes 1 and 2 of `proposals/startup-cost.md`: the refcount pass and
//! type application stop re-processing functions whose IR is final.
//!
//! Neither change is meant to alter what any program prints, so this whole
//! file is `guard`. The proposal's own words on Change 2: "A stale type is a
//! silent miscompile, not an error … The lib suite is green with the skip
//! on … That is evidence, not proof." These tests are the black-box half of
//! that proof; the checking mode the proposal asks for is the white-box
//! half (test plan, section 3.2).
//!
//! What is being stressed:
//!   * a fact about a global CHANGES (redefinition with another type, a
//!     method table gaining or replacing an entry) between the form that
//!     created a function and a later form that uses it;
//!   * the entry point keeps one function id across forms while its body is
//!     new every time;
//!   * a function compiled in one form is reused, unchanged, many forms
//!     later, with heap values whose retains and releases were placed once;
//!   * a failed form evicts functions; ids in the "done" set go stale.
//!
//! Rule for expected values: the answer is the correct one, or a reported
//! error where Tantalisp cannot yet do better. A stale answer is never
//! acceptable.
//!
//!     cargo test --test startup_incremental_passes -- --test-threads=1

mod startup_support;
use startup_support::{minimal, Session};

/// The rule for a fact that changed under a function: `src` answers the
/// correct NEW value, or fails with a reported error. Never anything else.
#[track_caller]
fn fresh_or_error(s: &mut Session, src: &str, fresh: &str) {
    match s.try_eval(src) {
        Ok(v) => assert_eq!(v, fresh, "`{src}` answered a stale or corrupt value"),
        Err(e) => assert!(!e.starts_with("PANIC:"), "`{src}`: {e}"),
    }
}

mod guard {
    use super::*;

    // ---- the entry point is new every form --------------------------------

    #[test]
    fn consecutive_forms_of_different_result_types() {
        // The entry point reuses FunctionId(0). A stale return type or rep
        // from the previous form would print the wrong thing.
        let mut s = minimal();
        for _ in 0..3 {
            s.is("(+ 1 2)", "3");
            s.is("(str \"a\" \"b\")", "ab");
            s.is("1.5", "1.5");
            s.is("(list 1 2)", "(1 2)");
            s.is("true", "true");
            s.is("nil", "nil");
            s.is(":k", ":k");
            s.is("[1 \"a\"]", "[1 a]");
            s.is("(* 2.0 2)", "4.0");
            s.is("\\c", "\\c");
            s.is("(< 1 2)", "true");
            s.is("{:a 1}", "{:a 1}");
            s.is("(if true 1 \"s\")", "1");
            s.is("(if false 1 \"s\")", "s");
        }
    }

    #[test]
    fn computing_forms_interleaved_with_declarations() {
        // With Change 3 a declaration has no entry point at all; the next
        // computing form must not inherit anything from the one before.
        let mut s = minimal();
        s.is("(+ 1 2)", "3");
        s.run("(def f (fn [x] (str x)))");
        s.is("(f 1)", "1");
        s.run("(def g (fn [x] (+ x 0.5)))");
        s.is("(g 1)", "1.5");
        s.run("(defmacro m [x] `(list ~x))");
        s.is("(m 1)", "(1)");
        s.run("(deftype P [x@Int])");
        s.is("(.x (P. 3))", "3");
        s.is("(+ 1 2)", "3");
        s.is("(f (g (.x (P. 3))))", "3.5");
    }

    // ---- a global's type changes ------------------------------------------

    #[test]
    fn top_level_reads_follow_a_global_through_type_changes() {
        let mut s = minimal();
        s.run("(def gx 1)");
        s.is("(+ gx 1)", "2");
        s.run("(def gx 2.5)");
        s.is("(+ gx 1)", "3.5");
        s.run("(def gx \"s\")");
        s.is("(str gx \"!\")", "s!");
        s.run("(def gx (list 1 2))");
        s.is("(first gx)", "1");
        s.run("(def gx :k)");
        s.is("gx", ":k");
        s.run("(def gx 7)");
        s.is("(+ gx 1)", "8");
    }

    #[test]
    fn functions_defined_after_each_type_change_see_the_new_type() {
        let mut s = minimal();
        s.run("(def gy 1)");
        s.run("(defn addy [] (+ gy 1))");
        s.is("(addy)", "2");
        s.run("(def gy 2.5)");
        s.run("(defn addy2 [] (+ gy 1))");
        s.is("(addy2)", "3.5");
        s.run("(def gy \"s\")");
        s.run("(defn stry [] (str gy \"!\"))");
        s.is("(stry)", "s!");
        s.run("(def gy 10)");
        s.run("(defn addy3 [] (+ gy 1))");
        s.is("(addy3)", "11");
    }

    #[test]
    fn a_compiled_reader_of_a_retyped_global_is_never_silently_stale() {
        // Today this is a reported "type assertion failed". The correct
        // answer is the new value. The OLD value, or a number read out of
        // a string's bits, is the miscompile Change 2 must not introduce.
        let mut s = minimal();
        s.run("(def gx 1)");
        s.run("(defn getx [] gx)");
        s.is("(getx)", "1");
        s.run("(def gx \"s\")");
        fresh_or_error(&mut s, "(getx)", "s");
        s.run("(def gx 2.5)");
        fresh_or_error(&mut s, "(getx)", "2.5");
        s.alive();
    }

    #[test]
    fn a_compiled_reader_follows_a_global_redefined_with_the_same_type() {
        let mut s = minimal();
        s.run("(def gx 1)");
        s.run("(defn getx [] gx)");
        s.run("(defn addx [n] (+ gx n))");
        s.is("(getx)", "1");
        s.is("(addx 1)", "2");
        s.run("(def gx 50)");
        s.is("(getx)", "50");
        s.is("(addx 1)", "51");
        s.run("(def gs \"a\")");
        s.run("(defn gets [] (str gs \"!\"))");
        s.is("(gets)", "a!");
        s.run("(def gs \"b\")");
        s.is("(gets)", "b!");
    }

    #[test]
    fn an_uncalled_reader_of_a_global_retyped_before_its_first_call() {
        // The original was analysed when gx was an Int and is not analysed
        // again. Its first clone is minted after gx became a String. Today
        // this is a reported "type assertion failed".
        let mut s = minimal();
        s.run("(def gx 1)");
        s.run("(defn showx [] (str gx))");
        s.run("(def gx \"s\")");
        fresh_or_error(&mut s, "(showx)", "s");
        s.run("(def gz 1)");
        s.run("(defn getz [] gz)");
        s.run("(def gz \"s\")");
        fresh_or_error(&mut s, "(getz)", "s");
        s.alive();
    }

    // ---- a function is redefined with another type ---------------------------

    #[test]
    fn an_uncalled_caller_of_a_function_redefined_with_another_return_type() {
        let mut s = minimal();
        s.run("(defn h [] 1)");
        s.run("(defn g [] (h))");
        s.run("(defn h [] \"s\")");
        s.is("(g)", "s");
        s.run("(defn h2 [x] (+ x 1))");
        s.run("(defn g2 [x] (str (h2 x) \"?\"))");
        s.run("(defn h2 [x] (list x))");
        s.is("(g2 1)", "(1)?");
    }

    #[test]
    fn new_callers_see_each_redefinition() {
        let mut s = minimal();
        s.run("(defn h [x] 1)");
        s.run("(defn g1 [x] (h x))");
        s.is("(g1 0)", "1");
        s.run("(defn h [x] \"s\")");
        s.run("(defn g2 [x] (h x))");
        s.is("(g2 0)", "s");
        s.run("(defn h [x] 2.5)");
        s.run("(defn g3 [x] (+ (h x) 1))");
        s.is("(g3 0)", "3.5");
        s.is("(h 0)", "2.5");
    }

    #[test]
    fn a_compiled_caller_of_a_retyped_function_is_never_corrupt() {
        // Pre-existing: the compiled caller keeps the old callee (see
        // startup_declarations::known_gaps). What it must never do is
        // treat the new function's result as the old type.
        let mut s = minimal();
        s.run("(defn h [x] 1)");
        s.run("(defn g [x] (+ (h x) 1))");
        s.is("(g 0)", "2");
        s.run("(defn h [x] \"s\")");
        match s.try_eval("(g 0)") {
            // Stale-but-consistent (2) is today's answer; an error would be
            // honest; anything else is a miscompile.
            Ok(v) => assert_eq!(v, "2", "the caller mixed the old type with the new callee"),
            Err(e) => assert!(!e.starts_with("PANIC:"), "{e}"),
        }
        s.alive();
    }

    // ---- a method table changes ------------------------------------------------

    #[test]
    fn a_generic_caller_follows_a_protocol_as_types_are_added() {
        let mut s = minimal();
        s.run("(defprotocol Len (len [x]))");
        s.run("(defn uselen [x] (len x))");
        s.run("(extend-type String Len (len [s] 1))");
        s.is("(uselen \"a\")", "1");
        s.run("(extend-type Int Len (len [i] 2))");
        s.is("(uselen 5)", "2");
        s.is("(uselen \"a\")", "1");
        s.run("(extend-type Float Len (len [f] 3))");
        s.is("(uselen 1.5)", "3");
        s.run("(deftype P [x@Int])");
        s.run("(extend-type P Len (len [p] (.x p)))");
        s.is("(uselen (P. 9))", "9");
        s.is("(map uselen (list \"a\" 5 1.5 (P. 4)))", "(1 2 3 4)");
    }

    #[test]
    fn an_arithmetic_caller_compiled_for_ints_accepts_a_record_added_later() {
        // `add` has an (Int, Int) clone before Arith gains a V row.
        let mut s = minimal();
        s.run("(defn add [a b] (+ a b))");
        s.is("(add 1 2)", "3");
        s.run("(deftype V [n@Int])");
        s.run("(extend-type V Arith (+ [a b] (V. (+ (.n a) (.n b)))))");
        s.is("(.n (add (V. 1) (V. 2)))", "3");
        s.is("(add 1 2)", "3");
        s.is("(add 1.5 2)", "3.5");
        s.is("(.n (+ (V. 3) (V. 4)))", "7");
        s.is("(reduce add 0 '(1 2 3))", "6");
    }

    #[test]
    fn an_uncalled_arithmetic_function_accepts_a_record_added_later() {
        let mut s = minimal();
        s.run("(defn add [a b] (+ a b))");
        s.run("(deftype V [n@Int])");
        s.run("(extend-type V Arith (+ [a b] (V. (+ (.n a) (.n b)))))");
        s.is("(.n (add (V. 1) (V. 2)))", "3");
        s.is("(add 1 2)", "3");
    }

    #[test]
    fn show_extended_after_a_printer_was_compiled() {
        let mut s = minimal();
        s.run("(deftype P [x@Int])");
        s.run("(defn pr [v] (str \"<\" v \">\"))");
        s.is("(pr 1)", "<1>");
        s.is("(pr (P. 1))", "<#P{:x 1}>");
        s.run("(deftype Q [x@Int])");
        s.run("(extend-type Q Show (show [q] \"Q!\"))");
        s.is("(pr (Q. 1))", "<Q!>");
        s.is("(pr 1)", "<1>");
    }

    #[test]
    fn a_protocol_declared_after_its_future_caller_was_defined() {
        // "A function whose answer depends on something declared later … is
        // not re-solved."
        let mut s = minimal();
        s.run("(defn measure [x] (size-of x))");
        s.run("(defprotocol Sized (size-of [x]))");
        s.run("(extend-type String Sized (size-of [s] 7))");
        s.is("(measure \"a\")", "7");
        s.run("(extend-type Int Sized (size-of [i] 8))");
        s.is("(measure 1)", "8");
    }

    // ---- several clones of one function ---------------------------------------

    #[test]
    fn one_function_specialised_for_several_types_over_time() {
        let mut s = minimal();
        s.run("(defn poly [x] (+ x 1))");
        s.is("(poly 1)", "2");
        s.run("(def spacer1 (fn [] 0))");
        s.is("(poly 1.5)", "2.5");
        s.run("(def spacer2 (fn [] 0))");
        s.is("(poly 2)", "3");
        s.is("(poly 2.5)", "3.5");
        s.err("(poly \"s\")");
        s.is("(poly 3)", "4");
        s.is("(map poly '(1 2))", "(2 3)");
        s.is("(map poly '(1.5 2.5))", "(2.5 3.5)");
    }

    #[test]
    fn a_higher_order_function_specialised_for_several_function_arguments() {
        let mut s = minimal();
        s.run("(defn twice [f x] (f (f x)))");
        s.is("(twice (fn [x] (+ x 1)) 5)", "7");
        s.is("(twice (fn [x] (str x \"a\")) \"b\")", "baa");
        s.is("(twice (fn [x] (* x 2.0)) 1.5)", "6.0");
        s.run("(defn inc2 [x] (+ x 2))");
        s.is("(twice inc2 0)", "4");
        s.is("(twice (fn [x] (+ x 1)) 5)", "7");
    }

    #[test]
    fn a_polymorphic_identity_across_many_forms() {
        let mut s = minimal();
        s.run("(defn id [x] x)");
        s.is("(id 1)", "1");
        s.is("(id \"s\")", "s");
        s.is("(id 1.5)", "1.5");
        s.is("(id (list 1 2))", "(1 2)");
        s.is("(id [1 2])", "[1 2]");
        s.is("(id :k)", ":k");
        s.is("(id nil)", "nil");
        s.is("(id true)", "true");
        s.is("(id {:a 1})", "{:a 1}");
        s.is("(id id)", "#<lambda>");
        s.is("(id 2)", "2");
        s.is("(id \"t\")", "t");
    }

    // ---- refcounts placed once, used for the whole session ----------------------

    #[test]
    fn a_string_function_reused_across_many_forms() {
        let mut s = minimal();
        s.run("(defn greet [name] (str \"hi \" name))");
        for i in 0..50 {
            s.is(&format!("(greet \"n{i}\")"), &format!("hi n{i}"));
        }
        s.run("(def kept (greet \"kept\"))");
        for _ in 0..20 {
            s.is("(greet kept)", "hi hi kept");
        }
        s.is("kept", "hi kept");
    }

    #[test]
    fn list_functions_reused_across_many_forms() {
        let mut s = minimal();
        s.run("(defn mk [n] (list n (* n 2) (* n 3)))");
        s.run("(defn total [xs] (reduce (fn [a b] (+ a b)) 0 xs))");
        s.run("(def shared (mk 10))");
        for i in 0..40 {
            s.is(&format!("(total (mk {i}))"), &(i * 6).to_string());
            s.is("(total shared)", "60");
        }
        s.is("shared", "(10 20 30)");
        s.is("(count shared)", "3");
    }

    #[test]
    fn a_global_collection_borrowed_by_many_later_forms() {
        let mut s = minimal();
        s.run("(def data [\"a\" \"b\" \"c\"])");
        s.run("(defn pick [v i] (nth v i))");
        s.run("(defn both [v] (str (nth v 0) (nth v 2)))");
        for _ in 0..40 {
            s.is("(pick data 1)", "b");
            s.is("(both data)", "ac");
            s.is("(count data)", "3");
        }
        s.is("data", "[a b c]");
    }

    #[test]
    fn a_closure_over_a_heap_value_called_across_many_forms() {
        let mut s = minimal();
        s.run("(defn prefixer [p] (fn [x] (str p x)))");
        s.run("(def hello (prefixer \"hello \"))");
        s.run("(def bye (prefixer \"bye \"))");
        for i in 0..30 {
            s.is(&format!("(hello {i})"), &format!("hello {i}"));
            s.is(&format!("(bye \"{i}\")"), &format!("bye {i}"));
        }
        s.is("(map hello '(1 2))", "(hello 1 hello 2)");
    }

    #[test]
    fn an_atom_updated_across_many_forms() {
        let mut s = minimal();
        s.run("(def log (atom '()))");
        s.run("(defn note [x] (swap! log (fn [l] (cons x l))))");
        for i in 0..40 {
            s.run(&format!("(note \"e{i}\")"));
        }
        s.is("(count (deref log))", "40");
        s.is("(first (deref log))", "e39");
        s.run("(def n (atom 0))");
        s.run("(defn bump [] (swap! n inc))");
        for _ in 0..40 {
            s.run("(bump)");
        }
        s.is("(deref n)", "40");
    }

    #[test]
    fn records_built_and_read_across_many_forms() {
        let mut s = minimal();
        s.run("(deftype Acc [name@String total@Int])");
        s.run("(defn deposit [a n] (Acc. (.name a) (+ (.total a) n)))");
        s.run("(def a0 (Acc. \"x\" 0))");
        let mut prev = "a0".to_string();
        for i in 1..=30 {
            s.run(&format!("(def a{i} (deposit {prev} {i}))"));
            prev = format!("a{i}");
        }
        s.is("(.total a30)", "465");
        s.is("(.name a30)", "x");
        s.is("(.total a0)", "0");
        s.is("(.total a15)", "120");
    }

    // ---- a long session ----------------------------------------------------------

    #[test]
    fn a_long_session_mixing_definitions_calls_and_redefinitions() {
        let mut s = minimal();
        let mut expected_sum = 0i64;
        for i in 0..60i64 {
            s.run(&format!("(defn step{i} [x] (+ x {i}))"));
            if i > 0 {
                // a caller of the previous definition, and a call chain
                s.run(&format!("(defn chain{i} [x] (step{i} (step{} x)))", i - 1));
                s.is(&format!("(chain{i} 0)"), &(i + i - 1).to_string());
            }
            if i % 9 == 0 {
                s.is(&format!("(map step{i} '(1 2))"), &format!("({} {})", 1 + i, 2 + i));
            }
            expected_sum += i;
        }
        let calls: Vec<String> = (0..60).map(|i| format!("(step{i} 0)")).collect();
        s.is(&format!("(+ {})", calls.join(" ")), &expected_sum.to_string());
        // Functions from the start of the session still work at the end,
        // with a type they have not seen before.
        s.is("(step0 1.5)", "1.5");
        s.is("(step3 1.5)", "4.5");
        s.is("(chain1 0.5)", "1.5");
    }

    #[test]
    fn recursion_defined_early_and_called_late() {
        let mut s = minimal();
        s.run("(defn fib [n] (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2)))))");
        s.run("(defn count-down [n acc] (if (= n 0) acc (count-down (- n 1) (+ acc 1))))");
        for i in 0..25 {
            s.run(&format!("(def filler{i} (fn [x] (list x {i})))"));
            s.is(&format!("(filler{i} :a)"), &format!("(:a {i})"));
        }
        s.is("(fib 20)", "6765");
        s.is("(count-down 100000 0)", "100000");
        s.is("(fib 10)", "55");
    }

    // ---- failed forms -------------------------------------------------------------

    #[test]
    fn a_compile_time_failure_between_good_calls() {
        // A failed batch evicts the functions it minted.
        let mut s = minimal();
        s.run("(defn f [x] (+ x 1))");
        s.is("(f 1)", "2");
        s.err("(f \"a\")");
        s.is("(f 1)", "2");
        s.err("(f \"a\")");
        s.is("(f 2.0)", "3.0");
        s.err("(f :k)");
        s.is("(f 3)", "4");
        s.alive();
    }

    #[test]
    fn a_failure_on_the_very_first_call() {
        let mut s = minimal();
        s.run("(defn f [x] (+ x 1))");
        s.err("(f \"a\")");
        s.is("(f 1)", "2");
        s.is("(map f '(1 2))", "(2 3)");
    }

    #[test]
    fn a_failure_inside_a_newly_defined_caller() {
        let mut s = minimal();
        s.run("(defn f [x] (+ x 1))");
        s.run("(defn bad-caller [] (f \"a\"))");
        s.err("(bad-caller)");
        s.run("(defn good-caller [] (f 1))");
        s.is("(good-caller)", "2");
        s.err("(bad-caller)");
        s.alive();
    }

    #[test]
    fn a_run_time_trap_between_good_calls() {
        let mut s = minimal();
        s.run("(defn at [v i] (nth v i))");
        s.is("(at [1 2 3] 1)", "2");
        s.err("(at [1 2 3] 9)");
        s.is("(at [1 2 3] 2)", "3");
        s.err("(at [1 2 3] 9)");
        s.is("(at [\"a\"] 0)", "a");
        s.alive();
    }

    #[test]
    fn many_failures_do_not_accumulate_damage() {
        let mut s = minimal();
        s.run("(defn f [x] (+ x 1))");
        for i in 0..40 {
            s.err("(f \"a\")");
            s.err("(undefined-thing-xyz)");
            s.is(&format!("(f {i})"), &(i + 1).to_string());
        }
        s.alive();
    }

    #[test]
    fn an_unknown_name_is_an_error_and_the_next_form_is_clean() {
        let mut s = minimal();
        s.err_has("(nosuch 1)", &["nosuch"]);
        s.is("(+ 1 2)", "3");
        s.err_has("nosuch-var", &["nosuch-var"]);
        s.is("(str \"a\")", "a");
        s.alive();
    }
}
