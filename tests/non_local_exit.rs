//! Non-local exit, phases N1 and N2 (`non-local-exit.md` §5, gates 1–12):
//! `call-with-prompt`, `abort-to-prompt`, `unwind-protect`, and runtime
//! errors as aborts to `:core/trap` carrying a `Trap` record.
//!
//!     cargo test --test non_local_exit -- --test-threads=1

mod common;
use common::session::{minimal, Session};

fn kind_session() -> Session {
    let mut s = minimal();
    s.run("(defn kind-of [thunk] (call-with-prompt :core/trap thunk (fn [t] (.kind t))))");
    s.run("(defn id [x] x)");
    s
}

// ============================================================================
// Prompts and aborts (gates 1–4)
// ============================================================================

#[test]
fn gate_1_a_thunk_that_returns_is_the_result() {
    minimal().is("(call-with-prompt ::t (fn [] 1) (fn [v] 2))", "1");
}

#[test]
fn gate_2_an_abort_hands_its_value_to_the_handler() {
    minimal().is("(call-with-prompt ::t (fn [] (+ 1 (abort-to-prompt ::t 5))) (fn [v] (* v 2)))", "10");
}

#[test]
fn gate_3_an_abort_passes_an_inner_prompt_with_another_tag() {
    minimal().is(
        "(call-with-prompt ::a
           (fn [] (call-with-prompt ::b (fn [] (abort-to-prompt ::a 1)) (fn [v] :inner)))
           (fn [v] :outer))",
        ":outer",
    );
}

#[test]
fn gate_3_the_inner_of_two_prompts_with_one_tag_takes_the_abort() {
    minimal().is(
        "(call-with-prompt ::a
           (fn [] (call-with-prompt ::a (fn [] (abort-to-prompt ::a 1)) (fn [v] :inner)))
           (fn [v] :outer))",
        ":inner",
    );
}

#[test]
fn gate_4_an_abort_from_inside_a_dynamic_call_reaches_the_prompt() {
    let mut s = minimal();
    s.run("(defn leave [x] (abort-to-prompt ::out x))");
    s.run("(defn call [f x] (f x))");
    s.is("(call-with-prompt ::out (fn [] (call leave 7)) (fn [v] (list :out v)))", "(:out 7)");
}

#[test]
fn gate_4_an_abort_from_inside_a_protocol_method_reaches_the_prompt() {
    let mut s = minimal();
    s.run("(defprotocol Leaver (leave-with [x]))");
    s.run("(deftype Box [v])");
    s.run("(extend-type Box Leaver (leave-with [x] (abort-to-prompt ::out (.v x))))");
    s.run("(defn id [x] x)");
    s.is("(call-with-prompt ::out (fn [] (leave-with (id (Box. 3)))) (fn [v] (list :out v)))", "(:out 3)");
}

#[test]
fn gate_4_an_abort_from_inside_a_reduce_over_a_vector_reaches_the_prompt() {
    minimal().is(
        "(call-with-prompt ::found
           (fn [] (reduce (fn [a x] (if (= x 3) (abort-to-prompt ::found x) (+ a x))) 0 [1 2 3 4]))
           (fn [v] (list :found v)))",
        "(:found 3)",
    );
}

#[test]
fn gate_4_an_abort_from_a_function_passed_to_map_reaches_the_prompt() {
    minimal().is(
        "(call-with-prompt ::found
           (fn [] (map (fn [x] (if (= x 3) (abort-to-prompt ::found x) x)) (list 1 2 3 4)))
           (fn [v] (list :found v)))",
        "(:found 3)",
    );
}

#[test]
fn nothing_is_undone_by_an_exit() {
    let mut s = minimal();
    s.run("(def n (atom 0))");
    s.is("(call-with-prompt ::t (fn [] (do (reset! n 5) (abort-to-prompt ::t 1))) (fn [v] @n))", "5");
}

#[test]
fn a_tag_can_be_any_value_compared_with_equals() {
    let mut s = minimal();
    s.is("(call-with-prompt 7 (fn [] (abort-to-prompt 7 :n)) (fn [v] v))", ":n");
    s.is("(let [t (gensym \"t\")] (call-with-prompt t (fn [] (abort-to-prompt t :g)) (fn [v] v)))", ":g");
}

// ============================================================================
// No prompt (gates 5, 9)
// ============================================================================

#[test]
fn gate_5_an_abort_with_no_prompt_is_a_trap_at_the_call() {
    let mut s = kind_session();
    s.is("(kind-of (fn [] (abort-to-prompt ::nobody 1)))", ":no-prompt");
    s.err_has("(abort-to-prompt ::nobody 1)", &["no prompt", ":user/nobody"]);
    s.alive();
}

#[test]
fn gate_5_a_prompt_that_has_returned_is_closed() {
    let mut s = minimal();
    s.is("(call-with-prompt ::t (fn [] 1) (fn [v] 2))", "1");
    s.err_has("(abort-to-prompt ::t 1)", &["no prompt"]);
}

#[test]
fn gate_9_an_uncaught_trap_prints_its_message_and_the_next_form_runs() {
    let mut s = minimal();
    s.err_has("(first (list))", &["first: empty collection"]);
    s.err_has("(error \"boom\")", &["boom"]);
    s.alive();
}

#[test]
fn gate_9_a_prompt_for_another_tag_does_not_catch_a_trap() {
    let mut s = minimal();
    s.err_has("(call-with-prompt ::t (fn [] (error \"boom\")) (fn [v] :caught))", &["boom"]);
    s.alive();
}

#[test]
fn an_abort_does_not_cross_a_top_level_form() {
    let mut s = minimal();
    s.run("(defn leave [] (abort-to-prompt ::t 1))");
    s.is("(call-with-prompt ::t (fn [] (leave)) (fn [v] :caught))", ":caught");
    s.err_has("(leave)", &["no prompt"]);
}

// ============================================================================
// Traps (gate 6)
// ============================================================================

#[test]
fn gate_6_a_trap_arrives_as_a_trap_record() {
    let mut s = minimal();
    s.is(
        "(call-with-prompt :core/trap (fn [] (first (list))) (fn [t] (list (.kind t) (.data t))))",
        "(:empty nil)",
    );
    s.is(
        "(call-with-prompt :core/trap (fn [] (first (list))) (fn [t] (.message t)))",
        "first: empty collection (List) has no first element",
    );
}

#[test]
fn gate_6_error_carries_its_data() {
    let mut s = minimal();
    s.is(
        "(call-with-prompt :core/trap (fn [] (error \"boom\" {:a 1})) (fn [t] (list (.kind t) (.message t) (.data t))))",
        "(:error boom {:a 1})",
    );
    s.err_has("(error \"boom\" {:a 1})", &["boom"]);
}

#[test]
fn gate_6_one_kind_per_class_of_failure() {
    let mut s = kind_session();
    s.run("(deftype P [x])");
    s.run("(defprotocol Shape (area [s]))");
    s.run("(defn deep [n] (if (= n 0) 0 (+ 1 ((id deep) (- n 1)))))");
    s.is("(kind-of (fn [] (error \"e\")))", ":error");
    s.is("(kind-of (fn [] (first (list))))", ":empty");
    s.is("(kind-of (fn [] (nth [1 2] 9)))", ":index");
    s.is("(kind-of (fn [] (keys (id [1 2]))))", ":type");
    s.is("(kind-of (fn [] (.y (id (P. 1)))))", ":type");
    s.is("(kind-of (fn [] (undefined-fn 1)))", ":undefined");
    s.is("(kind-of (fn [] ((id 5) 1)))", ":not-callable");
    s.is("(kind-of (fn [] (area (id 3))))", ":no-method");
    s.is("(kind-of (fn [] ((id (fn [a] a)) 1 2)))", ":arity");
    s.is("(kind-of (fn [] (deep 10000000)))", ":stack-depth");
    s.alive();
}

#[test]
fn a_trap_raised_again_keeps_its_kind_and_message() {
    let mut s = kind_session();
    s.is(
        "(kind-of (fn [] (call-with-prompt :core/trap (fn [] (nth [1] 5)) (fn [t] (abort-to-prompt :core/trap t)))))",
        ":index",
    );
    s.err_has(
        "(call-with-prompt :core/trap (fn [] (nth [1] 5)) (fn [t] (abort-to-prompt :core/trap t)))",
        &["nth: index 5 out of range"],
    );
    s.alive();
}

#[test]
fn a_caught_trap_leaves_nothing_behind_for_the_next_form() {
    let mut s = minimal();
    s.is("(call-with-prompt :core/trap (fn [] (error \"x\")) (fn [t] :caught))", ":caught");
    s.is("(+ 1 2)", "3");
}

// ============================================================================
// Handlers (gate 7)
// ============================================================================

#[test]
fn gate_7_an_abort_inside_a_handler_goes_to_the_next_prompt_out() {
    minimal().is(
        "(call-with-prompt ::a
           (fn [] (call-with-prompt ::a (fn [] (abort-to-prompt ::a 1)) (fn [v] (abort-to-prompt ::a (+ v 10)))))
           (fn [v] (list :outer v)))",
        "(:outer 11)",
    );
}

#[test]
fn gate_7_a_trap_inside_a_handler_goes_to_the_next_prompt_out() {
    let mut s = minimal();
    s.is(
        "(call-with-prompt :core/trap
           (fn [] (call-with-prompt :core/trap (fn [] (error \"first\")) (fn [t] (error \"second\"))))
           (fn [t] (.message t)))",
        "second",
    );
    s.err_has(
        "(call-with-prompt :core/trap (fn [] (error \"first\")) (fn [t] (error \"second\")))",
        &["second"],
    );
}

// ============================================================================
// Types (gate 8)
// ============================================================================

#[test]
fn gate_8_error_and_abort_do_not_widen_a_branch() {
    let mut s = minimal();
    s.run("(defn f [c] (if c (error \"x\") 1))");
    s.is("(get (inferred-type (f false)) :type)", "Int");
    s.is("(f false)", "1");
    s.run("(defn g [c x] (if c (abort-to-prompt ::t 1) (+ x 1.5)))");
    s.is("(get (inferred-type (g false 2.0)) :type)", "Float");
    s.is("(g false 2.0)", "3.5");
    s.is("(call-with-prompt ::t (fn [] (g true 2.0)) (fn [v] v))", "1");
}

#[test]
fn gate_8_a_function_that_never_returns_compiles() {
    let mut s = minimal();
    s.run("(defn always [] (error \"always\"))");
    s.is("(call-with-prompt :core/trap (fn [] (+ 1 (always))) (fn [t] (.message t)))", "always");
    s.is(
        "(call-with-prompt :core/trap (fn [] (let [x (error \"in let\")] (+ x 1))) (fn [t] (.message t)))",
        "in let",
    );
}

#[test]
fn gate_8_a_prompt_has_the_join_of_its_thunk_and_its_handler() {
    let mut s = minimal();
    s.is("(get (inferred-type (call-with-prompt ::t (fn [] 1.5) (fn [v] \"s\"))) :type)", "(Float | String)");
    s.is("(get (inferred-type (call-with-prompt :core/trap (fn [] (error \"x\")) (fn [t] \"s\"))) :type)", "String");
    s.is("(+ 1 (call-with-prompt ::t (fn [] 1) (fn [v] 2)))", "2");
    s.is("(+ 1 (call-with-prompt ::t (fn [] (abort-to-prompt ::t 5)) (fn [v] 2)))", "3");
}

// ============================================================================
// unwind-protect (gates 10–12)
// ============================================================================

#[test]
fn gate_10_the_cleanup_runs_once_when_the_thunk_returns() {
    let mut s = minimal();
    s.run("(def n (atom 0))");
    s.is("(unwind-protect (fn [] 7) (fn [] (swap! n inc)))", "7");
    s.is("@n", "1");
}

#[test]
fn gate_10_the_cleanup_runs_once_when_the_thunk_traps() {
    let mut s = minimal();
    s.run("(def n (atom 0))");
    s.is(
        "(call-with-prompt :core/trap
           (fn [] (unwind-protect (fn [] (error \"x\")) (fn [] (swap! n inc))))
           (fn [t] (list (.message t) @n)))",
        "(x 1)",
    );
    s.err_has("(unwind-protect (fn [] (error \"y\")) (fn [] (swap! n inc)))", &["y"]);
    s.is("@n", "2");
}

#[test]
fn gate_10_the_cleanup_runs_once_when_the_thunk_aborts_past_the_form() {
    let mut s = minimal();
    s.run("(def n (atom 0))");
    s.is(
        "(call-with-prompt ::out
           (fn [] (unwind-protect (fn [] (abort-to-prompt ::out 1)) (fn [] (swap! n inc))))
           (fn [v] (list v @n)))",
        "(1 1)",
    );
}

#[test]
fn gate_10_nested_cleanups_run_innermost_first() {
    let mut s = minimal();
    s.run("(def log (atom (list)))");
    s.is(
        "(call-with-prompt ::out
           (fn [] (unwind-protect
                    (fn [] (unwind-protect (fn [] (abort-to-prompt ::out 1)) (fn [] (swap! log conj :inner))))
                    (fn [] (swap! log conj :outer))))
           (fn [v] @log))",
        "(:outer :inner)",
    );
}

#[test]
fn gate_11_a_cleanup_that_aborts_replaces_the_exit_in_progress() {
    minimal().is(
        "(call-with-prompt ::b
           (fn [] (call-with-prompt ::a
                    (fn [] (unwind-protect (fn [] (abort-to-prompt ::a 1)) (fn [] (abort-to-prompt ::b 2))))
                    (fn [v] (list :a v))))
           (fn [v] (list :b v)))",
        "(:b 2)",
    );
}

#[test]
fn gate_11_a_cleanup_that_traps_replaces_the_exit_in_progress() {
    minimal().is(
        "(call-with-prompt :core/trap
           (fn [] (unwind-protect (fn [] (error \"body\")) (fn [] (error \"cleanup\"))))
           (fn [t] (.message t)))",
        "cleanup",
    );
}

#[test]
fn gate_12_the_cleanup_value_is_discarded() {
    minimal().is("(unwind-protect (fn [] :body) (fn [] :cleanup))", ":body");
}

// ============================================================================
// Many exits
// ============================================================================

#[test]
fn a_thousand_prompts_in_a_loop_half_of_them_trapping() {
    let mut s = minimal();
    s.run(
        "(defn count-traps [n]
           (loop [i 0 caught 0]
             (if (= i n)
               caught
               (recur (+ i 1)
                      (+ caught (call-with-prompt :core/trap
                                  (fn [] (if (= 0 (mod i 2)) (error \"e\") 0))
                                  (fn [t] 1)))))))",
    );
    s.is("(count-traps 1000)", "500");
    s.alive();
}
