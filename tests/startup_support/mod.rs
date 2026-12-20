//! Shared harness for the `startup_*` test binaries, which cover
//! `proposals/startup-cost.md` (test plan: `proposals/startup-cost-test-plan.md`).
//!
//! Every test is a Lisp source string in, a printed result (or an error) out.
//! Nothing here reads compiler internals, so the tests survive the rewrite the
//! proposal describes.
//!
//! Each test file has up to three modules:
//!
//! * `new_behaviour` — what the proposal introduces. FAILS on `feat/atoms`.
//! * `guard` — semantics the proposal must not change. Passes today and must
//!   keep passing after each of the five changes.
//! * `known_gaps` — `#[ignore]`d. Behaviour where Tantalisp disagrees with
//!   Clojure / Common Lisp today and the proposal does not promise a fix.
//!   Listed so the gap is visible and the test is ready.
//!
//! Run with `--test-threads=1` (LLVM is not thread-safe within one process).
#![allow(dead_code)] // each test binary uses a different subset

use std::panic::{catch_unwind, AssertUnwindSafe};
use tantalisp::Tantalisp;

/// One REPL session.
pub struct Session(Tantalisp<'static>);

/// A session with the test suite's prelude subset (`defn`, `cond`, `swap!`,
/// `map`, `filter`, `reduce`, `inc`, `not`, `ns`, …). Fast to construct.
pub fn minimal() -> Session {
    Session(Tantalisp::new_minimal_prelude(false, false, false).expect("init with minimal prelude"))
}

/// A session with the whole prelude. Slow on `feat/atoms`; use only where the
/// prelude's own macros are the subject.
pub fn full() -> Session {
    Session(Tantalisp::new(false, false, false).expect("init with full prelude"))
}

/// Like [`minimal`], with the compiler's debug dump on for every form.
pub fn minimal_debug() -> Session {
    Session(Tantalisp::new_minimal_prelude(true, false, false).expect("init with minimal prelude, debug"))
}

/// Like [`minimal`], with the `--print-ir` pre-pass on. That pre-pass lowers
/// each source string a second time, as a dry run over the same state.
pub fn minimal_print_ir() -> Session {
    Session(Tantalisp::new_minimal_prelude(false, false, true).expect("init with minimal prelude, print-ir"))
}

impl Session {
    /// Evaluate every form in `src`; the last form's printed result, or the
    /// error text. A Rust panic inside the compiler is reported as an error
    /// whose text starts with `PANIC:`.
    pub fn try_eval(&mut self, src: &str) -> Result<String, String> {
        match catch_unwind(AssertUnwindSafe(|| self.0.eval(src))) {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(e.to_string()),
            Err(p) => {
                let msg = p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "<non-string panic>".to_string());
                Err(format!("PANIC: {msg}"))
            }
        }
    }

    /// Evaluate `src`, which must succeed; returns the printed result.
    #[track_caller]
    pub fn run(&mut self, src: &str) -> String {
        match self.try_eval(src) {
            Ok(v) => v,
            Err(e) => panic!("`{src}` failed: {e}"),
        }
    }

    /// `src` must evaluate to exactly `expected` (the REPL's printed form).
    #[track_caller]
    pub fn is(&mut self, src: &str, expected: &str) {
        match self.try_eval(src) {
            Ok(v) => assert_eq!(v, expected, "result of `{src}`"),
            Err(e) => panic!("`{src}` should be `{expected}` but failed: {e}"),
        }
    }

    /// `src` must fail with a reported error: not succeed, and not panic
    /// inside the compiler. Returns the error text.
    #[track_caller]
    pub fn err(&mut self, src: &str) -> String {
        match self.try_eval(src) {
            Ok(v) => panic!("`{src}` should be an error but answered `{v}`"),
            Err(e) if e.starts_with("PANIC:") => {
                panic!("`{src}` should be a reported error, not a compiler panic: {e}")
            }
            Err(e) => e,
        }
    }

    /// `src` must fail with a reported error whose text contains every one
    /// of `needles` (case-insensitive).
    #[track_caller]
    pub fn err_has(&mut self, src: &str, needles: &[&str]) -> String {
        let e = self.err(src);
        let low = e.to_lowercase();
        for n in needles {
            assert!(low.contains(&n.to_lowercase()), "error for `{src}` should mention `{n}`, got: {e}");
        }
        e
    }

    /// The session still evaluates fresh code and fresh definitions correctly.
    /// Call after an expected error: a failed form must not poison the session.
    #[track_caller]
    pub fn alive(&mut self) {
        self.is("(+ 40 2)", "42");
        self.run("(def alive-probe (fn [x] (* x 2)))");
        self.is("(alive-probe 21)", "42");
    }
}

/// `t__12` → true for prefix `t`: the printed shape of a generated symbol.
pub fn is_gensym_of(sym: &str, prefix: &str) -> bool {
    match sym.strip_prefix(prefix).and_then(|r| r.strip_prefix("__")) {
        Some(n) => !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}
