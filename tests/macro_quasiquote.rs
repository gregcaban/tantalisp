//! End-to-end regression tests for quasiquote vectors, gensym hygiene in `let`
//! bindings, and value-tag preservation in vector literals.
//!
//! These cover a chain of bugs found together (2026-06-29):
//!   1. `let` rejected namespace-qualified binding names, so any macro using the
//!      idiomatic `(let [t# ~a] ...)` gensym pattern failed to compile.
//!   2. quasiquote didn't recurse into vectors at all — `~x` inside `[...]` was
//!      never unquoted, so binding vectors in templates were inert.
//!   3. vector construction boxed every unboxed element as Int, so a `false`
//!      stored in a vector came back as `0` — which made `(or false x)` (whose
//!      expansion binds the test value in a let/vector) return the wrong branch.
//!
//! Run with:
//!     cargo test --test macro_quasiquote -- --test-threads=1

use tantalisp::Tantalisp;

fn fresh() -> Tantalisp<'static> {
    Tantalisp::new(false, false, false).expect("init with prelude")
}

const OR: &str = "(defmacro or [a b] `(let [t# ~a] (if t# t# ~b)))";

// ---- quasiquote vectors --------------------------------------------------

#[test]
fn qq_vector_unquotes_elements() {
    let mut t = fresh();
    t.eval("(defmacro pair [x] `[~x ~x])").unwrap();
    assert_eq!(t.eval("(pair 5)").unwrap(), "[5 5]");
}

#[test]
fn qq_vector_mixes_literal_and_unquote() {
    let mut t = fresh();
    // bare `0` is a template literal; `~x` is the unquoted arg.
    t.eval("(defmacro tagged [x] `[0 ~x])").unwrap();
    assert_eq!(t.eval("(tagged 9)").unwrap(), "[0 9]");
}

#[test]
fn qq_vector_splice_is_rejected() {
    let mut t = fresh();
    // `vec` takes positional args; ~@ splice inside a vector is unsupported and
    // must be a clean parse error, not a crash.
    assert!(t.eval("(defmacro bad [xs] `[~@xs])").is_err());
}

// ---- gensym hygiene in let bindings --------------------------------------

#[test]
fn gensym_let_macro_truthy_branch() {
    let mut t = fresh();
    t.eval(OR).unwrap();
    assert_eq!(t.eval("(or 3 4)").unwrap(), "3");
}

#[test]
fn gensym_let_macro_falsy_branch() {
    // Regression: `(or false 7)` must take the else branch and return 7. Before
    // the vector-tag fix it returned 0 (the `false` bound in the gensym let was
    // stored as Int 0, which is truthy here).
    let mut t = fresh();
    t.eval(OR).unwrap();
    assert_eq!(t.eval("(or false 7)").unwrap(), "7");
}

#[test]
fn gensym_let_macro_false_false() {
    let mut t = fresh();
    t.eval(OR).unwrap();
    assert_eq!(t.eval("(or false false)").unwrap(), "false");
}

#[test]
fn non_gensym_template_local_in_let() {
    // A non-gensym local introduced by a template is parse-time qualified to the
    // macro's namespace; `let` must still accept it as a current-ns binding.
    let mut t = fresh();
    t.eval("(defmacro dbl [a] `(let [tmp ~a] (+ tmp tmp)))").unwrap();
    assert_eq!(t.eval("(dbl 21)").unwrap(), "42");
}

// ---- value-tag preservation in vectors -----------------------------------

#[test]
fn vector_preserves_bool_elements() {
    // `(vec false 7)` used to render `[0 7]`: an unboxed bool was boxed as Int.
    let mut t = fresh();
    assert_eq!(t.eval("(vec false 7)").unwrap(), "[false 7]");
    assert_eq!(t.eval("(vec false true 0 1)").unwrap(), "[false true 0 1]");
}

// ---- macroexpand ---------------------------------------------------------

#[test]
fn macroexpand_prelude_macros() {
    let mut t = fresh();
    assert_eq!(t.eval("(macroexpand '(when true 1))").unwrap(), "(if true (do 1) nil)");
    assert_eq!(t.eval("(macroexpand '(unless false 42))").unwrap(), "(if false nil (do 42))");
}

#[test]
fn macroexpand_shows_gensym() {
    // The CONTRACT is that `t#` becomes one fresh symbol used consistently
    // throughout the expansion — not that the counter reads any particular
    // number. Asserting the literal `t__1` made this test a hostage to how
    // many gensyms the prelude happens to burn before user code runs (it
    // reads t__19 now that the prelude carries the L1 macros).
    let mut t = fresh();
    t.eval(OR).unwrap();
    let expanded = t.eval("(macroexpand '(or 3 4))").unwrap();

    let sym = expanded
        .strip_prefix("(let [")
        .and_then(|s| s.split_once(' '))
        .map(|(sym, _)| sym.to_string())
        .unwrap_or_else(|| panic!("unexpected expansion shape: {expanded}"));

    assert!(sym.starts_with("t__"), "gensym must derive from `t#`, got `{sym}` in {expanded}");
    assert_eq!(expanded, format!("(let [{sym} 3] (if {sym} {sym} 4))"),
        "the same gensym must appear at every occurrence");
}

#[test]
fn macroexpand_non_macro_is_identity() {
    // A non-macro form expands to itself (printed as data, not evaluated).
    let mut t = fresh();
    assert_eq!(t.eval("(macroexpand '(+ 1 2))").unwrap(), "(+ 1 2)");
}
