//! Regression tests for calling a value that isn't a function.
//!
//! Calling an undefined symbol used to SEGFAULT: `runtime_get_var` returns nil
//! for an unbound global, and the indirect-call path dereferenced that nil as a
//! `ClosureLayout` (reading `function_id` off a null pointer). The codegen now
//! guards the callee's tag and routes non-lambdas to
//! `value_not_a_function_error_handler`, which records a clean error and yields
//! nil — so the process exits cleanly with a message instead of crashing.
//!
//! These run the real binary in a child process and assert it was NOT killed by
//! a signal (a segfault would set `status.signal()`), which is the property that
//! actually regressed. Run with:
//!     cargo test --test undefined_call -- --test-threads=1

use std::io::Write;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};

/// Feed `src` to the binary on stdin and return (signal, exit_code, stderr).
/// `signal` is `Some` only if the process was killed by a signal (e.g. SIGSEGV).
fn run(src: &str) -> (Option<i32>, Option<i32>, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tantalisp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tantalisp");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(src.as_bytes())
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait for child");
    (
        out.status.signal(),
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn calling_undefined_symbol_does_not_segfault() {
    let (signal, code, stderr) = run("(typoo 3)\n");
    assert_eq!(signal, None, "process was killed by a signal (segfault?) — stderr:\n{stderr}");
    assert_eq!(code, Some(1), "expected a clean error exit");
    assert!(
        stderr.contains("undefined variable"),
        "expected an 'undefined variable' message, got:\n{stderr}"
    );
}

#[test]
fn calling_a_scalar_does_not_segfault() {
    // `(x 1 2)` where x is an Int. Today this is caught at compile time, but it
    // must never crash regardless of which layer rejects it.
    let (signal, _code, stderr) = run("(def x 5)\n(x 1 2)\n");
    assert_eq!(signal, None, "process was killed by a signal (segfault?) — stderr:\n{stderr}");
}

#[test]
fn calling_an_undefined_higher_order_arg_does_not_segfault() {
    // An undefined name passed into a HOF — the indirect call inside `map`
    // hits the nil callee. Must surface a clean error, not crash.
    //
    // The name must be one the prelude does NOT define: this test used `inc`
    // until the core library grew one, at which point it silently stopped
    // testing anything (the call succeeded, so "expected a clean error exit"
    // failed). Pick something no library will plausibly claim.
    let (signal, code, stderr) = run("(map no-such-fn-anywhere (range 5))\n");
    assert_eq!(signal, None, "process was killed by a signal (segfault?) — stderr:\n{stderr}");
    assert_eq!(code, Some(1), "expected a clean error exit");
}
