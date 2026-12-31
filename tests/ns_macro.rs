//! End-to-end tests for the `ns` macro and a catalog of what `require`
//! and `ns` currently support, plus what they DON'T support.
//!
//! The `ns` macro is a thin convenience defined in `prelude.tlsp`:
//!     (defmacro ns [ns-name & clauses]
//!       `(do (in-ns ~ns-name) ~@clauses))
//!
//! Both regular clauses (def, defn, let) and quoted-spec clauses
//! (`(require 'foo)`, `(require '[foo :as f])`, etc.) work — the parser
//! desugars `'foo` to `(quote foo)`, so the quote survives macro splices.
//!
//! The unsupported tests are intentionally `assert!(...is_err())` so they
//! document the boundary and will start failing the day we implement the
//! missing feature (signaling the test should be promoted to a positive
//! assertion).
//!
//! Run with:
//!     cargo test --test ns_macro -- --test-threads=1

use tantalisp::Tantalisp;

fn fresh() -> Tantalisp<'static> {
    Tantalisp::new(false, false, false).expect("init with prelude")
}

// ============================================================================
// Implemented — ns macro for non-require clauses
// ============================================================================

#[test]
fn ns_macro_switches_namespace() {
    let mut t = fresh();
    t.eval("(ns my.app)").unwrap();
    t.eval("(def x 42)").unwrap();
    let result = t.eval("my.app/x").unwrap();
    assert_eq!(result, "42");
}

#[test]
fn ns_macro_with_def_clauses() {
    let mut t = fresh();
    t.eval("(ns my.app (def x 100) (def y 200))").unwrap();
    assert_eq!(t.eval("my.app/x").unwrap(), "100");
    assert_eq!(t.eval("my.app/y").unwrap(), "200");
}

#[test]
fn ns_macro_with_defn_clauses() {
    let mut t = fresh();
    t.eval(
        "(ns my.lib \
            (def pi 3) \
            (defn double [x] (* x 2)))",
    ).unwrap();
    assert_eq!(t.eval("(my.lib/double 21)").unwrap(), "42");
    assert_eq!(t.eval("my.lib/pi").unwrap(), "3");
}

#[test]
fn ns_macro_re_entry_is_safe() {
    let mut t = fresh();
    t.eval("(ns my.app)").unwrap();
    t.eval("(def a 1)").unwrap();
    t.eval("(ns my.app (def b 2))").unwrap();
    assert_eq!(t.eval("my.app/a").unwrap(), "1");
    assert_eq!(t.eval("my.app/b").unwrap(), "2");
}

// ============================================================================
// Implemented — `ns` macro + `(require '<spec>)` clauses
// ============================================================================
//
// These work end-to-end now that `'foo` desugars to `(quote foo)` at parse
// time, which lets quoted forms survive macro `~@` splices intact.
// Previously `SExpr::Quoted` was a parse-time-only AST variant with no
// runtime tag — round-tripping through JIT eval erased the quote, breaking
// `(ns ... (require '...))`.

#[test]
fn ns_macro_with_require_bare() {
    let mut t = fresh();
    t.eval("(ns my.app (require 'tests.fixtures.greet))").unwrap();
    assert_eq!(t.eval("tests.fixtures.greet/hello").unwrap(), "42");
}

#[test]
fn ns_macro_with_require_as() {
    let mut t = fresh();
    t.eval("(ns my.app (require '[tests.fixtures.g :as g]))").unwrap();
    assert_eq!(t.eval("g/hi").unwrap(), "1");
}

#[test]
fn ns_macro_with_require_refer() {
    let mut t = fresh();
    t.eval("(ns my.app (require '[tests.fixtures.r :refer [foo]]))").unwrap();
    assert_eq!(t.eval("foo").unwrap(), "7");
}

#[test]
fn ns_macro_with_require_and_def_mixed() {
    let mut t = fresh();
    t.eval(
        "(ns my.app \
            (require 'tests.fixtures.greet)) \
            (def x 100)",
    ).unwrap();
    assert_eq!(t.eval("my.app/x").unwrap(), "100");
    assert_eq!(t.eval("tests.fixtures.greet/hello").unwrap(), "42");
}

#[test]
fn do_form_also_works_for_in_ns_plus_require() {
    // Confirms the explicit form (without going through the ns macro)
    // produces the same outcome — `ns` is just sugar for this.
    let mut t = fresh();
    t.eval("(do (in-ns my.app) (require 'tests.fixtures.greet))").unwrap();
    assert_eq!(t.eval("tests.fixtures.greet/hello").unwrap(), "42");
}

// ============================================================================
// Clojure-style keyword require specs — `:as` / `:refer`
// ============================================================================

#[test]
fn require_keyword_as_clause_works() {
    let mut t = fresh();
    t.eval("(require '[tests.fixtures.g :as g])").unwrap();
    assert_eq!(t.eval("g/hi").unwrap(), "1");
}

#[test]
fn require_keyword_refer_clause_works() {
    let mut t = fresh();
    t.eval("(require '[tests.fixtures.r :refer [foo]])").unwrap();
    assert_eq!(t.eval("foo").unwrap(), "7");
}

// ============================================================================
// `(ns ... (:require ...))` clause form
// ============================================================================
//
// The `ns` macro interprets a `(:require ...)` clause (Clojure-style) rather
// than splicing it verbatim: each spec becomes its own `(require 'spec)` call.

#[test]
fn ns_require_clause_loads_namespace() {
    let mut t = fresh();
    t.eval("(ns my.app (:require [tests.fixtures.greet]))").unwrap();
    assert_eq!(t.eval("tests.fixtures.greet/hello").unwrap(), "42");
}

#[test]
fn ns_require_as_alias() {
    let mut t = fresh();
    t.eval("(ns my.app (:require [tests.fixtures.g :as g]))").unwrap();
    assert_eq!(t.eval("g/hi").unwrap(), "1");
}

#[test]
fn ns_require_refer_list() {
    let mut t = fresh();
    t.eval("(ns my.app (:require [tests.fixtures.r :refer [foo]]))").unwrap();
    assert_eq!(t.eval("foo").unwrap(), "7");
}

#[test]
fn ns_require_refer_all() {
    // :refer :all brings in every public symbol of the namespace.
    let mut t = fresh();
    t.eval("(ns my.app (:require [tests.fixtures.r :refer :all]))").unwrap();
    assert_eq!(t.eval("foo").unwrap(), "7");
    assert_eq!(t.eval("bar").unwrap(), "8");
}

#[test]
fn ns_require_combined_as_and_refer() {
    // One spec can combine :as and :refer (order-independent).
    let mut t = fresh();
    t.eval("(ns my.app (:require [tests.fixtures.r :as r :refer [foo]]))").unwrap();
    assert_eq!(t.eval("foo").unwrap(), "7");      // referred
    assert_eq!(t.eval("r/bar").unwrap(), "8");    // via alias
}

#[test]
fn ns_require_multiple_specs() {
    // A :require clause with several specs expands to one require call each.
    let mut t = fresh();
    t.eval("(ns my.app (:require [tests.fixtures.g :as g] [tests.fixtures.r :refer [foo]]))")
        .unwrap();
    assert_eq!(t.eval("g/hi").unwrap(), "1");
    assert_eq!(t.eval("foo").unwrap(), "7");
}

// ============================================================================
// require-level capabilities (the ns clause expands onto these)
// ============================================================================

#[test]
fn require_refer_all() {
    let mut t = fresh();
    t.eval("(require '[tests.fixtures.r :refer :all])").unwrap();
    assert_eq!(t.eval("foo").unwrap(), "7");
    assert_eq!(t.eval("bar").unwrap(), "8");
}

#[test]
fn require_combined_as_and_refer() {
    let mut t = fresh();
    t.eval("(require '[tests.fixtures.r :as r :refer [foo]])").unwrap();
    assert_eq!(t.eval("foo").unwrap(), "7");
    assert_eq!(t.eval("r/bar").unwrap(), "8");
}

// ============================================================================
// NOT implemented — :exclude (no exclude capability in Namespaces yet)
// ============================================================================

#[test]
fn unsupported_exclude_clause_fails() {
    let mut t = fresh();
    let result = t.eval("(require '[tests.fixtures.r :exclude [foo]])");
    assert!(
        result.is_err(),
        ":exclude unsupported — got {:?}",
        result
    );
}
