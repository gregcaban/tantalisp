//! Every macro the prelude defines, checked against Clojure's results, on a
//! session with the WHOLE prelude loaded.
//!
//! All `guard`: these pass today. They are here because Change 4 of
//! `proposals/startup-cost.md` moves all 35 prelude macros from substitution
//! to compiled functions, and because loading the prelude is itself the
//! largest exercise of Changes 1, 2, 3 and 5 (283 declarations, no entry
//! functions, nothing specialised until used).
//!
//! The prelude's macros cover the mechanisms that are easy to break:
//!   * recursive expansion: `and`, `or`, `cond`, `->`, `->>`, `as->`
//!   * a `name#` in a template: `swap!`, `and`, `or`, `time`, `when-first`
//!   * a quoted `'v#` handed to an expansion-time helper that must come out
//!     as the template's own symbol: `some->`, `some->>`, `cond->`,
//!     `cond->>`, `doto`, `case`, `condp`
//!   * helpers called at expansion time: `declare`, `case`, `condp`, `ns`
//!   * a parameter used several times: `if-let`, `when-let`, `if-some`
//!
//! Sessions are shared by several assertions because the full prelude takes
//! seconds to load on `feat/atoms`.
//!
//!     cargo test --test startup_prelude_macros -- --test-threads=1

mod startup_support;
use startup_support::full;

mod guard {
    use super::*;

    #[test]
    fn the_prelude_loads_and_its_functions_work() {
        let mut s = full();
        s.is("(+ 1 2)", "3");
        s.is("(map inc '(1 2 3))", "(2 3 4)");
        s.is("(filter (fn [x] (> x 1)) [1 2 3])", "(2 3)");
        s.is("(reduce + 0 (range 5))", "10");
        s.is("(reverse '(1 2 3))", "(3 2 1)");
        s.is("(count (take 3 (range 10)))", "3");
        s.is("(not true)", "false");
        s.is("(second [1 2 3])", "2");
        s.is("(last '(1 2 3))", "3");
        s.alive();
    }

    #[test]
    fn defn_when_unless_and_their_relatives() {
        let mut s = full();
        s.is("(defn sq [x] (* x x))", "#<lambda>");
        s.is("(sq 7)", "49");
        s.run("(defn- hidden [x] (+ x 1))");
        s.is("(hidden 1)", "2");
        s.run("(defn multi [x] (+ x 1) (+ x 2))"); // a body of several forms
        s.is("(multi 1)", "3");
        s.is("(when true 1 2 3)", "3");
        s.is("(when false 1)", "nil");
        s.is("(when nil 1)", "nil");
        s.is("(unless false 1 2)", "2");
        s.is("(unless true 1)", "nil");
        s.is("(when-not false :a :b)", ":b");
        s.is("(when-not true :a)", "nil");
        s.is("(if-not false :then :else)", ":then");
        s.is("(if-not true :then :else)", ":else");
        s.is("(comment (this is (not evaluated)) at all)", "nil");
        // Bodies are not evaluated when the test fails.
        s.run("(def c (atom 0))");
        s.is("(when false (reset! c 1))", "nil");
        s.is("(unless true (reset! c 1))", "nil");
        s.is("(deref c)", "0");
    }

    #[test]
    fn and_or_have_clojures_value_and_short_circuit_semantics() {
        let mut s = full();
        s.is("(and)", "true");
        s.is("(and 1)", "1");
        s.is("(and 1 2 3)", "3");
        s.is("(and 1 false 3)", "false");
        s.is("(and 1 nil 3)", "nil");
        s.is("(or)", "nil");
        s.is("(or 1)", "1");
        s.is("(or nil false 3)", "3");
        s.is("(or nil false)", "false");
        s.is("(or false nil)", "nil");
        s.is("(or 1 2)", "1");
        // Each form is evaluated at most once, and not past the answer.
        s.run("(def c (atom 0))");
        s.is("(or (swap! c inc) (swap! c inc))", "1");
        s.is("(deref c)", "1");
        s.is("(and (swap! c inc) false (swap! c inc))", "false");
        s.is("(deref c)", "2");
        // The gensym does not capture a caller's `v`.
        s.is("(let [v 5] (or nil v))", "5");
        s.is("(let [v 5] (and true v))", "5");
        s.is("(let [v 5] (or nil false nil v))", "5");
        // Nested, and long.
        s.is("(and (or nil 1) (or false 2))", "2");
        s.is("(or (and 1 nil) (and 2 3))", "3");
        s.is("(and 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20)", "20");
        s.is("(or nil nil nil nil nil nil nil nil nil nil nil nil nil nil 15)", "15");
    }

    #[test]
    fn cond_case_condp() {
        let mut s = full();
        s.is("(cond)", "nil");
        s.is("(cond false 1 true 2)", "2");
        s.is("(cond false 1 nil 2)", "nil");
        s.is("(cond false 1 :else 3)", "3");
        s.run("(defn sign [n] (cond (< n 0) :neg (= n 0) :zero :else :pos))");
        s.is("(map sign '(-1 0 1))", "(:neg :zero :pos)");
        s.is("(case 2 1 :one 2 :two :other)", ":two");
        s.is("(case 9 1 :one 2 :two :other)", ":other");
        s.is("(case 9 1 :one 2 :two)", "nil");
        s.is("(case :b :a 1 :b 2 3)", "2");
        s.is("(case \"x\" \"x\" :str :no)", ":str");
        // The test expression is evaluated once.
        s.run("(def c (atom 0))");
        s.is("(case (swap! c inc) 1 :one 2 :two :other)", ":one");
        s.is("(deref c)", "1");
        // The gensym does not capture a caller's `v`.
        s.is("(let [v 2] (case v 1 :one 2 :two :other))", ":two");
        s.is("(let [v :mine] (case 1 1 v :other))", ":mine");
        s.is("(condp = 2 1 :one 2 :two :other)", ":two");
        s.is("(condp = 9 1 :one 2 :two :other)", ":other");
        s.is("(let [v 2] (condp = v 1 :one 2 :two :other))", ":two");
        s.is("(let [v :mine] (condp = 1 1 v :other))", ":mine");
    }

    #[test]
    fn binding_macros() {
        let mut s = full();
        s.is("(if-let [x 5] (+ x 1) :none)", "6");
        s.is("(if-let [x nil] (+ x 1) :none)", ":none");
        s.is("(if-let [x false] :yes :none)", ":none");
        s.is("(when-let [x 5] :ignored (+ x 1))", "6");
        s.is("(when-let [x nil] (+ x 1))", "nil");
        s.is("(if-some [x false] :some :none)", ":some");
        s.is("(if-some [x nil] :some :none)", ":none");
        s.is("(when-some [x 0] (+ x 1))", "1");
        s.is("(when-some [x nil] (+ x 1))", "nil");
        s.is("(when-first [x '(7 8 9)] (* x 2))", "14");
        s.is("(when-first [x [4 5]] x)", "4");
        // The bound expression is evaluated once.
        s.run("(def c (atom 0))");
        s.is("(if-let [x (swap! c inc)] x :none)", "1");
        s.is("(deref c)", "1");
        // The binding shadows an outer variable of the same name, and the
        // gensym in when-first does not capture a caller's `s`.
        s.is("(let [x 1] (if-let [x 2] x :none))", "2");
        s.is("(let [s 3] (when-first [x (list s)] (+ x s)))", "6");
    }

    #[test]
    fn threading_macros() {
        let mut s = full();
        s.is("(-> 5)", "5");
        s.is("(-> 5 inc)", "6");
        s.is("(-> 5 (+ 1) (* 2))", "12");
        s.is("(-> 10 (- 1) (- 2))", "7");
        s.is("(->> 5 (- 1))", "-4");
        s.is("(->> '(1 2 3) (map inc) (filter (fn [x] (> x 2))))", "(3 4)");
        s.is("(->> (range 5) (map (fn [x] (* x x))) (reduce + 0))", "30");
        s.is("(as-> 5 x (+ x 1) (* x 2) (- 100 x))", "88");
        s.is("(as-> 5 x)", "5");
        s.is("(some-> 5 inc inc)", "7");
        s.is("(some-> nil inc)", "nil");
        s.is("(some-> {:a {:b 1}} (get :a) (get :b))", "1");
        s.is("(some-> {:a {:b 1}} (get :x) (get :b))", "nil");
        s.is("(some->> '(1 2) (map inc))", "(2 3)");
        s.is("(some->> nil (map inc))", "nil");
        s.is("(cond-> 1 true inc false (* 100) true (+ 10))", "12");
        s.is("(cond-> 1)", "1");
        s.is("(cond->> '(1 2) true (map inc) false (map dec))", "(2 3)");
        // The value is evaluated once, and the gensym does not capture `v`.
        s.run("(def c (atom 0))");
        s.is("(some-> (swap! c inc) inc)", "2");
        s.is("(deref c)", "1");
        s.is("(let [v 10] (some-> 1 (+ v)))", "11");
        s.is("(let [v 10] (cond-> 1 (> v 5) (+ v)))", "11");
        s.is("(let [v 10] (some->> 1 (+ v)))", "11");
    }

    #[test]
    fn doto_doseq_dotimes_and_side_effects() {
        let mut s = full();
        s.run("(def a (atom 0))");
        s.is("(deref (doto a (reset! 5) (swap! inc)))", "6");
        s.is("(let [v 100] (deref (doto a (reset! v))))", "100");
        s.run("(def acc (atom '()))");
        s.run("(doseq [x '(1 2 3)] (swap! acc (fn [l] (cons x l))))");
        s.is("(deref acc)", "(3 2 1)");
        s.run("(def n (atom 0))");
        s.run("(dotimes [i 5] (swap! n + i))");
        s.is("(deref n)", "10");
        s.run("(dotimes [i 3] (swap! n inc) (swap! n inc))");
        s.is("(deref n)", "16");
        // swap! with extra arguments, and with an expression for the atom.
        s.is("(swap! n + 4)", "20");
        s.is("(swap! n (fn [x y z] (+ x y z)) 1 2)", "23");
        s.is("(swap! (first (list n)) inc)", "24");
        // The atom expression is evaluated once.
        s.run("(def picks (atom 0))");
        s.run("(defn pick [] (do (swap! picks inc) n))");
        s.run("(swap! (pick) inc)");
        s.is("(deref picks)", "1");
        s.is("(deref n)", "25");
        // The gensym in swap! does not capture a caller's `a`.
        s.is("(let [a 2] (swap! n + a))", "27");
    }

    #[test]
    fn declare_assert_time_and_typed_atom() {
        let mut s = full();
        s.run("(declare later-a later-b)");
        s.run("(defn use-later [] (+ (later-a) (later-b)))");
        s.run("(defn later-a [] 1)");
        s.run("(defn later-b [] 2)");
        s.is("(use-later)", "3");
        s.is("(assert true)", "nil");
        s.is("(assert (= 1 1))", "nil");
        s.is("(time (+ 1 2))", "3");
        s.is("(time (str \"a\" \"b\"))", "ab");
        s.is("(let [start 5 result 6 end 7] (time (+ start result end)))", "18");
        s.run("(def ta (typed-atom 0 Int))");
        s.is("(swap! ta inc)", "1");
        s.is("(deref ta)", "1");
        s.err("(reset! ta \"s\")");
        s.is("(deref ta)", "1");
        s.alive();
    }

    #[test]
    fn the_ns_macro() {
        let mut s = full();
        s.run("(ns my.app)");
        s.run("(def x 42)");
        s.is("my.app/x", "42");
        s.run("(ns my.lib (def pi 3) (defn double [x] (* x 2)))");
        s.is("(my.lib/double 21)", "42");
        s.is("my.lib/pi", "3");
        s.run("(ns other.app)");
        s.is("(my.lib/double my.app/x)", "84");
        // Prelude macros keep working from a user namespace.
        s.is("(when (and true (or nil 1)) (-> 1 inc))", "2");
        s.run("(defn classify [n] (cond (< n 0) :neg :else (case n 0 :zero :pos)))");
        s.is("(map classify '(-1 0 1))", "(:neg :zero :pos)");
    }

    #[test]
    fn prelude_macros_nested_in_each_other_and_in_function_bodies() {
        let mut s = full();
        s.run(
            "(defn describe [x] \
               (cond (nil? x) :nil \
                     (and (int? x) (or (< x 0) (> x 100))) :extreme \
                     (int? x) (case x 0 :zero 1 :one :int) \
                     :else (if-let [n (when (string? x) (count x))] \
                             (-> n (* 2) (+ 1)) \
                             :unknown)))",
        );
        s.is("(describe nil)", ":nil");
        s.is("(describe -5)", ":extreme");
        s.is("(describe 500)", ":extreme");
        s.is("(describe 0)", ":zero");
        s.is("(describe 1)", ":one");
        s.is("(describe 50)", ":int");
        s.is("(describe \"abc\")", "7");
        s.is("(describe :k)", ":unknown");
        s.is("(map describe (list nil 0 \"ab\"))", "(:nil :zero 5)");
        // A loop whose recur sits inside when / cond expansions.
        s.run(
            "(defn sum-to [n] \
               (loop [i 0 acc 0] \
                 (cond (> i n) acc \
                       :else (recur (inc i) (+ acc i)))))",
        );
        s.is("(sum-to 100000)", "5000050000");
        s.is("(loop [i 0] (when (< i 100000) (recur (inc i))))", "nil");
    }

    #[test]
    fn macroexpand_of_prelude_macros() {
        let mut s = full();
        s.is("(macroexpand '(when c a b))", "(if c (do a b) nil)");
        s.is("(macroexpand '(unless c a))", "(if c nil (do a))");
        s.is("(macroexpand '(defn f [x] x))", "(def f (fn [x] x))");
        s.is("(macroexpand '(-> a (b 1) c))", "(c (b a 1))");
        s.is("(macroexpand '(->> a (b 1) c))", "(c (b 1 a))");
        s.is("(macroexpand '(if-not c a b))", "(if c b a)");
        s.is("(macroexpand '(cond a 1 :else 2))", "(if a 1 (if :else 2 nil))");
        s.is("(macroexpand '(and a))", "a");
        s.is("(macroexpand '(or))", "nil");
    }

    #[test]
    fn a_long_session_using_prelude_macros_throughout() {
        let mut s = full();
        s.run("(def total (atom 0))");
        for i in 0..40 {
            s.run(&format!(
                "(defn step{i} [x] (when (and (int? x) (or (> x -1) false)) (-> x (+ {i}) (* 2))))"
            ));
            s.is(&format!("(step{i} 1)"), &((1 + i) * 2).to_string());
            s.run(&format!("(swap! total + (step{i} 0))"));
        }
        s.is("(deref total)", "1560");
        s.is("(step0 nil)", "nil");
        s.is("(map step3 '(1 2))", "(8 10)");
        s.alive();
    }
}

/// Tantalisp disagrees with Clojure here today, and the proposal does not
/// promise a fix. Ignored; see the test plan, "Findings".
mod known_gaps {
    use super::*;

    #[test]
    #[ignore = "pre-existing: when-first over an empty collection traps in `first` instead of answering nil"]
    fn when_first_over_an_empty_collection() {
        // Clojure: nil for both. The literal '() fails to compile instead
        // ("Bottom in get_int_operand").
        let mut s = full();
        s.is("(when-first [x (filter (fn [y] (> y 9)) '(1 2))] (* x 2))", "nil");
        s.is("(when-first [x '()] (* x 2))", "nil");
    }
}
