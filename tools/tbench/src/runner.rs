//! Concatenates a benchmark file with the timing driver, runs the target
//! implementation's command against it with a timeout, and returns raw
//! stdout + wall time. Implementation-specific bits (which binary, which
//! driver, how to invoke it) live in `impls`; this module only knows the
//! generic concatenate-temp-file-and-run-with-timeout shape.

use crate::impls::ImplSpec;
use anyhow::{Context, Result, bail};
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

pub struct RunResult {
    pub stdout: String,
    /// The program's own diagnostics — what a FAILED/TIMEOUT row needs to
    /// say why.
    pub stderr: String,
    pub process_wall_ms: f64,
    pub timed_out: bool,
}

/// The lexer doesn't support `;`-comments yet (CLAUDE.md TODO), so strip
/// whole-line comments before feeding source to the binary. Only whole-line
/// `;`-prefixed comments appear in our benchmark/driver sources today, so a
/// line-level strip is sufficient (no inline-comment or string-literal
/// awareness needed).
fn strip_line_comments(src: &str) -> String {
    src.lines()
        .filter(|line| !line.trim_start().starts_with(';'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Substitute `%WARMUP%` / `%ITERS%` in the driver template, concatenate it
/// after the benchmark source, write to a temp file (named with the impl's
/// own source extension, since e.g. Racket needs a `.rkt` file to accept its
/// leading `#lang racket` line), and return its path.
fn build_temp_file(
    bench_src: &Path,
    driver_path: &Path,
    ext: &str,
    warmup: u32,
    iters: u32,
) -> Result<std::path::PathBuf> {
    let bench_code = std::fs::read_to_string(bench_src)
        .with_context(|| format!("reading {}", bench_src.display()))?;
    let driver_template = std::fs::read_to_string(driver_path)
        .with_context(|| format!("reading {}", driver_path.display()))?;
    let driver_code = driver_template
        .replace("%WARMUP%", &warmup.to_string())
        .replace("%ITERS%", &iters.to_string());

    let combined = format!(
        "{}\n{}\n",
        strip_line_comments(&bench_code),
        strip_line_comments(&driver_code)
    );

    let pid = std::process::id();
    let nanos = Instant::now().elapsed().as_nanos(); // monotonic-ish disambiguator
    let tmp_path = std::env::temp_dir().join(format!("tbench_{pid}_{nanos}.{ext}"));
    std::fs::write(&tmp_path, combined)
        .with_context(|| format!("writing {}", tmp_path.display()))?;
    Ok(tmp_path)
}

/// Runs the given implementation against a concatenated bench+driver temp
/// file, enforcing `timeout_secs`. Returns stdout captured so far even on
/// timeout (killed process' partial output, if any — typically empty since
/// our drivers only reach `bench:result` at the very end).
pub fn run(
    repo_root: &Path,
    spec: &ImplSpec,
    driver_path: &Path,
    bench_src: &Path,
    warmup: u32,
    iters: u32,
    timeout_secs: u64,
) -> Result<RunResult> {
    let tmp_path = build_temp_file(bench_src, driver_path, spec.source_ext, warmup, iters)?;

    let start = Instant::now();
    let mut cmd = crate::impls::build_command(repo_root, spec, &tmp_path)?;
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawning impl {}", spec.name))?;

    let timeout = Duration::from_secs(timeout_secs);
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                bail!("waiting on child process: {e}");
            }
        }
    }
    let process_wall_ms = start.elapsed().as_secs_f64() * 1000.0;

    let mut stdout = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }

    let _ = std::fs::remove_file(&tmp_path);

    Ok(RunResult {
        stdout,
        stderr,
        process_wall_ms,
        timed_out,
    })
}
