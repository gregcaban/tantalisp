//! Regression tests for `runtime_get_var` / `runtime_set_var` and the
//! `def` / redef pipeline that drives them.
//!
//! These tests catch a class of bugs where the global slot vector is
//! grown or written in a way that corrupts neighbor slots. The
//! historical bug: `runtime_set_var` used `Vec::insert(idx, val)`
//! (which *shifts* every following element right by one) instead of
//! `slots[idx] = val`. With that bug, redefining a symbol whose slot
//! index was below the current length would push every later binding
//! down by one slot — so a subsequent `runtime_get_var(y)` would
//! return whatever used to live at `slot[y-1]`.
//!
//! Run with:
//!     cargo test --test runtime_vars -- --test-threads=1

use tantalisp::Tantalisp;

fn fresh() -> Tantalisp<'static> {
    // No prelude — fewer pre-allocated slots means we exercise the
    // small-index path of `runtime_set_var`, where the shift bug bit
    // hardest.
    Tantalisp::new_without_prelude(false, false, false)
        .expect("Failed Tantalisp::new_without_prelude ")
}

// ---------------------------------------------------------------------------
// Basic define / lookup
// ---------------------------------------------------------------------------

#[test]
fn def_then_read_roundtrips() {
    let mut t = fresh();
    t.eval("(def x 42)").unwrap();
    assert_eq!(t.eval("x").unwrap(), "42");
}

#[test]
fn multiple_defs_each_read_correctly() {
    let mut t = fresh();
    t.eval("(def a 1)").unwrap();
    t.eval("(def b 2)").unwrap();
    t.eval("(def c 3)").unwrap();
    t.eval("(def d 4)").unwrap();
    assert_eq!(t.eval("a").unwrap(), "1");
    assert_eq!(t.eval("b").unwrap(), "2");
    assert_eq!(t.eval("c").unwrap(), "3");
    assert_eq!(t.eval("d").unwrap(), "4");
}

// ---------------------------------------------------------------------------
// Redefinition — this is the bug-bait section
// ---------------------------------------------------------------------------

#[test]
fn redef_preserves_value() {
    let mut t = fresh();
    t.eval("(def x 1)").unwrap();
    t.eval("(def x 99)").unwrap();
    assert_eq!(t.eval("x").unwrap(), "99");
}

#[test]
fn redef_does_not_corrupt_later_neighbor() {
    // The exact reproducer for the Vec::insert-shift bug:
    //   def x 1        -> slot[?x] = 1
    //   def y 2        -> slot[?y] = 2   (?y > ?x)
    //   def x 3        -> bug: insert(slot[?x], 3) shifts y's binding
    //                     down a slot; reading y returns 1.
    //   correct:         slot[?x] = 3, slot[?y] still = 2
    let mut t = fresh();
    t.eval("(def x 1)").unwrap();
    t.eval("(def y 2)").unwrap();
    t.eval("(def x 3)").unwrap();
    assert_eq!(t.eval("x").unwrap(), "3");
    assert_eq!(t.eval("y").unwrap(), "2");
}

#[test]
fn redef_does_not_corrupt_earlier_neighbor() {
    // Same idea, but redefining the *later* symbol — ensures we're
    // not just lucky about ordering.
    let mut t = fresh();
    t.eval("(def a 10)").unwrap();
    t.eval("(def b 20)").unwrap();
    t.eval("(def b 200)").unwrap();
    assert_eq!(t.eval("a").unwrap(), "10");
    assert_eq!(t.eval("b").unwrap(), "200");
}

#[test]
fn redef_in_chain_does_not_cascade() {
    // Lots of neighbors so any shift is visible.
    let mut t = fresh();
    for (name, val) in [("a", 1), ("b", 2), ("c", 3), ("d", 4), ("e", 5)] {
        t.eval(&format!("(def {} {})", name, val)).unwrap();
    }
    // Redefine each in arbitrary order and check the whole world.
    t.eval("(def c 30)").unwrap();
    t.eval("(def a 10)").unwrap();
    t.eval("(def e 50)").unwrap();
    t.eval("(def b 20)").unwrap();
    t.eval("(def d 40)").unwrap();
    assert_eq!(t.eval("a").unwrap(), "10");
    assert_eq!(t.eval("b").unwrap(), "20");
    assert_eq!(t.eval("c").unwrap(), "30");
    assert_eq!(t.eval("d").unwrap(), "40");
    assert_eq!(t.eval("e").unwrap(), "50");
}

#[test]
fn redef_with_type_change_works() {
    // Slot stores a tagged pointer, so the type can shift across redefs.
    let mut t = fresh();
    t.eval("(def v 7)").unwrap();
    assert_eq!(t.eval("v").unwrap(), "7");
    t.eval("(def v true)").unwrap();
    assert_eq!(t.eval("v").unwrap(), "true");
    t.eval("(def v '(1 2 3))").unwrap();
    assert_eq!(t.eval("v").unwrap(), "(1 2 3)");
}

#[test]
fn redef_to_lambda_then_call_works() {
    let mut t = fresh();
    t.eval("(def f 1)").unwrap();
    t.eval("(def g 2)").unwrap();
    t.eval("(def f (fn [x] (+ x 100)))").unwrap();
    // g must survive the redefinition of f.
    assert_eq!(t.eval("g").unwrap(), "2");
    assert_eq!(t.eval("(f 5)").unwrap(), "105");
}

#[test]
fn lambda_capturing_global_sees_latest_value_after_redef() {
    // Globals are looked up dynamically at call time via runtime_get_var,
    // so a lambda that references x should see redefinitions of x.
    let mut t = fresh();
    t.eval("(def x 1)").unwrap();
    t.eval("(def get-x (fn [] x))").unwrap();
    assert_eq!(t.eval("(get-x)").unwrap(), "1");
    t.eval("(def x 42)").unwrap();
    assert_eq!(t.eval("(get-x)").unwrap(), "42");
}

// ---------------------------------------------------------------------------
// Many defs — exercise slot vector growth
// ---------------------------------------------------------------------------

#[test]
fn many_defs_all_readable() {
    let mut t = fresh();
    // 32 symbols forces at least one Vec::resize past the small-cap default.
    for i in 0..32 {
        t.eval(&format!("(def s{} {})", i, i * 7)).unwrap();
    }
    for i in 0..32 {
        let got = t.eval(&format!("s{}", i)).unwrap();
        assert_eq!(got, (i * 7).to_string(), "slot {} corrupted", i);
    }
}

#[test]
fn many_defs_then_redef_middle_is_isolated() {
    let mut t = fresh();
    for i in 0..16 {
        t.eval(&format!("(def s{} {})", i, i)).unwrap();
    }
    // Redefine a symbol with neighbors on both sides.
    t.eval("(def s8 8888)").unwrap();
    for i in 0..16 {
        let expected = if i == 8 { 8888 } else { i };
        let got = t.eval(&format!("s{}", i)).unwrap();
        assert_eq!(got, expected.to_string(), "slot s{} corrupted", i);
    }
}

// ---------------------------------------------------------------------------
// Cross-namespace defs share the same slot vector but distinct symbol ids
// ---------------------------------------------------------------------------

#[test]
fn same_name_in_two_namespaces_are_distinct_slots() {
    let mut t = fresh();
    t.eval("(in-ns app.a)").unwrap();
    t.eval("(def x 1)").unwrap();
    t.eval("(in-ns app.b)").unwrap();
    t.eval("(def x 2)").unwrap();
    assert_eq!(t.eval("app.a/x").unwrap(), "1");
    assert_eq!(t.eval("app.b/x").unwrap(), "2");
}

#[test]
fn redef_in_one_namespace_does_not_affect_another() {
    let mut t = fresh();
    t.eval("(in-ns app.a)").unwrap();
    t.eval("(def x 1)").unwrap();
    t.eval("(in-ns app.b)").unwrap();
    t.eval("(def x 2)").unwrap();
    t.eval("(in-ns app.a)").unwrap();
    t.eval("(def x 11)").unwrap();
    assert_eq!(t.eval("app.a/x").unwrap(), "11");
    assert_eq!(t.eval("app.b/x").unwrap(), "2");
}

// ---------------------------------------------------------------------------
// Undefined var lookup — should error, not segfault
// ---------------------------------------------------------------------------

#[test]
fn undefined_var_lookup_errors() {
    let mut t = fresh();
    let result = t.eval("nonexistent-symbol-xyz");
    assert!(
        result.is_err(),
        "expected error for undefined var, got {:?}",
        result
    );
}

#[test]
fn undefined_var_after_unrelated_def_still_errors() {
    let mut t = fresh();
    t.eval("(def a 1)").unwrap();
    let result = t.eval("b");
    assert!(
        result.is_err(),
        "expected error for undefined `b`, got {:?}",
        result
    );
}
