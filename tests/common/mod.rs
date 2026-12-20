//! Shared harness for end-to-end tests that drive the REAL tantalisp binary in
//! a child process.
//!
//! WHY A SUBPROCESS: refcount bugs surface as a `panic!` inside `free_lisp_val`
//! or a segfault, both of which run across the `extern "C"` FFI boundary and
//! ABORT the process — they cannot be caught with `catch_unwind`. Running the
//! built binary in a child process contains a crash to a single failed
//! assertion instead of taking the whole test binary down.
#![allow(dead_code)] // each test crate uses a different subset of this harness

pub mod session;

use std::io::Write;
use std::process::{Command, Stdio};

/// Feed `expr` to the built tantalisp binary on stdin (prelude auto-loads in
/// JIT REPL mode) and return `(exited_cleanly, full_stdout)`.
pub fn run(expr: &str) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tantalisp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn tantalisp binary");

    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(expr.as_bytes())
        .expect("write expr to child stdin");

    let out = child.wait_with_output().expect("wait for child");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Like `run`, but distinguishes a clean error exit from a crash: returns the
/// exit code (`None` means killed by a signal — segfault/abort), stdout, and
/// stderr. For tests asserting a graceful runtime ERROR, where `run`'s
/// `status.success()` cannot tell "exit 1 with a message" from SIGSEGV.
pub fn run_with_stderr(expr: &str) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tantalisp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn tantalisp binary");

    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(expr.as_bytes())
        .expect("write expr to child stdin");

    let out = child.wait_with_output().expect("wait for child");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Assert the binary evaluated `expr` cleanly and printed `expected` somewhere
/// in its output. A crash (segfault / abort) fails here instead of aborting the
/// whole test binary.
pub fn assert_evals(expr: &str, expected: &str) {
    let (ok, out) = run(expr);
    assert!(ok, "tantalisp crashed evaluating `{expr}`\n--- stdout ---\n{out}");
    assert!(
        out.contains(expected),
        "evaluating `{expr}` did not produce `{expected}`\n--- stdout ---\n{out}"
    );
}

/// Assert the binary did not crash evaluating `expr` (output content unchecked).
pub fn assert_no_crash(expr: &str) {
    let (ok, out) = run(expr);
    assert!(ok, "tantalisp crashed evaluating `{expr}`\n--- stdout ---\n{out}");
}

/// Harness for the lazy-sequence suite: timeouts, traps, diagnostics, RSS.
pub mod lazy;
