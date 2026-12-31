//! End-to-end tests for Step 6 — prelude loaded into `core` namespace.
//!
//! These exercise the full prelude path: `Tantalisp::new()` loads
//! `prelude.tlsp`, which declares `(in-ns core)` at the top, so all
//! prelude defs and macros land in `core`. Every namespace auto-refers
//! `core` (via `Namespaces::new` for `user` and `create_namespace` for
//! anything created later), so bare names resolve everywhere.
//!
//! Run with:
//!     cargo test --test prelude_namespace -- --test-threads=1

use tantalisp::Tantalisp;

fn with_prelude() -> Tantalisp<'static> {
    Tantalisp::new(false, false, false).expect("init with prelude")
}

#[test]
fn prelude_function_resolves_bare_from_user() {
    let mut t = with_prelude();
    let result = t.eval("(map (fn [x] (* x 2)) '(1 2 3))").unwrap();
    assert_eq!(result, "(2 4 6)");
}

#[test]
fn prelude_function_resolves_via_core_qualifier() {
    let mut t = with_prelude();
    let result = t.eval("(core/map (fn [x] (* x 2)) '(1 2 3))").unwrap();
    assert_eq!(result, "(2 4 6)");
}

#[test]
fn prelude_macro_resolves_bare_from_user() {
    let mut t = with_prelude();
    let result = t.eval("(when :true 42)").unwrap();
    assert_eq!(result, "42");
}

#[test]
fn user_can_shadow_prelude_def() {
    let mut t = with_prelude();
    // sentinel value 999 (we can't use a keyword like :overridden — lexer only
    // supports :true/:false for now)
    t.eval("(def map (fn [_ _] 999))").unwrap();
    // bare `map` now resolves to user's def
    let result = t.eval("(map (fn [x] x) '(1 2 3))").unwrap();
    assert_eq!(result, "999");
    // core/map still the original
    let real = t.eval("(core/map (fn [x] (* x 2)) '(1 2))").unwrap();
    assert_eq!(real, "(2 4)");
}

#[test]
fn fresh_ns_via_in_ns_sees_prelude() {
    let mut t = with_prelude();
    t.eval("(in-ns my.app)").unwrap();
    // my.app auto-refers `core` via create_namespace, so bare prelude names resolve
    let result = t.eval("(map (fn [x] (* x 2)) '(1 2 3))").unwrap();
    assert_eq!(result, "(2 4 6)");
}

#[test]
fn map_filter_reduce_compose() {
    // Classic functional pipeline: sum of squares of odd numbers in 1..10.
    // Exercises three prelude fns chained together, all resolving via the
    // core inherits chain.
    let mut t = with_prelude();
    let result = t.eval(
        "(reduce + 0 \
           (map (fn [x] (* x x)) \
             (filter (fn [x] (= (mod x 2) 1)) \
               (range 11))))",
    ).unwrap();
    // 1^2 + 3^2 + 5^2 + 7^2 + 9^2 = 1 + 9 + 25 + 49 + 81 = 165
    assert_eq!(result, "165");
}
