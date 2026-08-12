//! End-to-end tests for `in-ns` and `(require ...)`.
//!
//! These exercise the full pipeline: parse → macro-expand → IR → codegen →
//! JIT → `runtime_require` → `Tantalisp::process_require` → recursive
//! `eval_source` → loaded file's `in-ns` → next form sees the loaded ns.
//!
//! Run with:
//!     cargo test --test require_integration -- --test-threads=1
//!
//! LLVM is not fully thread-safe across simultaneous Context/ExecutionEngine
//! creation, so the single-threaded flag is required.

use tantalisp::Tantalisp;

fn fresh() -> Tantalisp<'static> {
    // JIT mode, no prelude (tests don't need it and skipping it is much faster).
    Tantalisp::new_without_prelude(false, false, false)
        .expect("Failed Tantalisp::new_without_prelude ")
}

#[test]
fn in_ns_switches_current_namespace() {
    let mut t = fresh();
    t.eval("(in-ns my.app)").unwrap();
    t.eval("(def x 42)").unwrap();
    let result = t.eval("my.app/x").unwrap();
    assert_eq!(result, "42");
}

#[test]
fn require_bare_loads_namespace_and_qualified_lookup_works() {
    let mut t = fresh();
    t.eval("(require 'tests.fixtures.greet)").unwrap();
    let result = t.eval("tests.fixtures.greet/hello").unwrap();
    assert_eq!(result, "42");
}

#[test]
fn require_bare_list_form_loads_namespace() {
    let mut t = fresh();
    t.eval("(require '(tests.fixtures.greet))").unwrap();
    let result = t.eval("tests.fixtures.greet/hello").unwrap();
    assert_eq!(result, "42");
}

#[test]
fn require_bare_vector_form_loads_namespace() {
    let mut t = fresh();
    t.eval("(require '[tests.fixtures.greet])").unwrap();
    let result = t.eval("tests.fixtures.greet/hello").unwrap();
    assert_eq!(result, "42");
}

#[test]
fn require_is_idempotent() {
    let mut t = fresh();
    t.eval("(require 'tests.fixtures.once)").unwrap();
    // second require should be a no-op, not re-evaluate the file
    t.eval("(require 'tests.fixtures.once)").unwrap();
    let result = t.eval("tests.fixtures.once/x").unwrap();
    assert_eq!(result, "1");
}

#[test]
fn require_as_creates_resolvable_alias() {
    let mut t = fresh();
    t.eval("(require '[tests.fixtures.g :as g])").unwrap();
    let result = t.eval("g/hi").unwrap();
    assert_eq!(result, "1");
}

#[test]
fn require_refer_imports_bare_names() {
    let mut t = fresh();
    t.eval("(require '[tests.fixtures.r :refer [foo]])").unwrap();
    // foo was :refer'd — bare reference resolves
    assert_eq!(t.eval("foo").unwrap(), "7");
    // bar was NOT :refer'd — only the fully qualified form works
    assert_eq!(t.eval("tests.fixtures.r/bar").unwrap(), "8");
}

#[test]
fn require_propagates_missing_namespace_as_error() {
    let mut t = fresh();
    let result = t.eval("(require 'nonexistent.fake.lib)");
    assert!(
        result.is_err(),
        "require of missing namespace should propagate as Err, got: {:?}",
        result
    );
}

#[test]
fn multiple_requires_in_one_form() {
    // Direct regression guard for the compiler-handle save/restore fix: the
    // first require recursively compiles the loaded namespace, and its exit
    // must RESTORE (not null) the outer compiler handle, or the second require
    // in the same compiled `do` fails with "require called without Tantalisp
    // context". (The `ns` macro relies on this for multi-spec :require.)
    let mut t = fresh();
    t.eval("(do (require '[tests.fixtures.g :as g]) (require '[tests.fixtures.r :refer [foo]]))")
        .unwrap();
    assert_eq!(t.eval("g/hi").unwrap(), "1");
    assert_eq!(t.eval("foo").unwrap(), "7");
}
