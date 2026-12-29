//! Harness for the lazy-sequence acceptance suite (`docs/lazy-seqs-test-plan.md`).
//!
//! Every test is a Tantalisp PROGRAM in a string, fed to the real binary on
//! stdin, and an assertion on what it printed. Three reasons it is a child
//! process and not `Tantalisp::eval`:
//!
//! - what these tests guard against is a segfault (`cons` onto a seq), a stack
//!   overflow (deep free, stacked views) or a hang (a `filter` that is not
//!   lazy over `(range)`), none of which `catch_unwind` can contain;
//! - a hang needs a TIMEOUT, and only a child can be killed;
//! - max RSS and the allocation counter are per-process measurements.
//!
//! A child pays the whole prelude load, so a test batches the checks that
//! belong together into one program and compares the printed lines.
//!
//! `TANTALISP_BIN=target/release/tantalisp cargo test --test 'lazy_*'` runs the
//! suite against another build of the binary (the release one starts several
//! times faster than the one `cargo test` builds).
//! `TANTALISP_TEST_PREAMBLE=file.tlsp` evaluates a file of definitions before
//! every program, for trying the suite against a userland prototype.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Enough for a prelude load on a busy machine plus a small program.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);
/// For the tests that walk millions of elements.
pub const LONG_TIMEOUT: Duration = Duration::from_secs(1200);

/// Printed by the harness after the program: its presence proves every form
/// ran, and the lines before it are the program's own output.
const DONE: &str = "<<done>>";

/// The interpreter's `println` shows a string with its quotes.
fn is_done(line: &str) -> bool {
    line == DONE || line.trim_matches('"') == DONE
}

pub struct Outcome {
    /// `None`: killed by a signal (segfault, abort) or by the timeout.
    pub code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    /// What the program printed, without the prelude banner, up to the done
    /// marker. `None` when the marker is missing: a form failed or crashed.
    pub fn lines(&self) -> Option<Vec<String>> {
        let mut out = Vec::new();
        for line in self.stdout.lines() {
            if is_done(line) {
                return Some(out);
            }
            if line.starts_with("Loaded standard library") || line.starts_with("GC monitoring enabled") {
                continue;
            }
            out.push(line.to_string());
        }
        None
    }

    /// Compiler diagnostics: stderr lines that are a `warning:` or a `hint:`.
    pub fn diagnostics(&self) -> Vec<String> {
        self.stderr
            .lines()
            .filter(|l| l.starts_with("warning:") || l.starts_with("hint:"))
            .map(str::to_string)
            .collect()
    }

    pub fn describe(&self) -> String {
        let how = if self.timed_out {
            "TIMED OUT (killed)".to_string()
        } else {
            match self.code {
                Some(c) => format!("exit code {c}"),
                None => "KILLED BY A SIGNAL (segfault or abort)".to_string(),
            }
        };
        format!("{how}\n--- stdout ---\n{}\n--- stderr ---\n{}", tail(&self.stdout), tail(&self.stderr))
    }
}

/// The end of a possibly huge output (an infinite seq printed until killed).
fn tail(s: &str) -> String {
    const KEEP: usize = 3000;
    if s.len() <= KEEP {
        return s.to_string();
    }
    let mut start = s.len() - KEEP;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("… ({} bytes cut)\n{}", start, &s[start..])
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn binary() -> PathBuf {
    match std::env::var_os("TANTALISP_BIN") {
        Some(p) => {
            let p = PathBuf::from(p);
            if p.is_absolute() { p } else { repo_root().join(p) }
        }
        None => PathBuf::from(env!("CARGO_BIN_EXE_tantalisp")),
    }
}

pub struct Run<'a> {
    pub src: &'a str,
    pub args: &'a [&'a str],
    pub env: &'a [(&'a str, &'a str)],
    /// Defaults to the repo root, where `prelude.tlsp` is found.
    pub cwd: Option<&'a Path>,
    pub timeout: Duration,
    /// Run under this wrapper (`/usr/bin/time -l`), binary appended.
    pub wrapper: &'a [&'a str],
}

impl<'a> Run<'a> {
    pub fn new(src: &'a str) -> Self {
        Run { src, args: &[], env: &[], cwd: None, timeout: DEFAULT_TIMEOUT, wrapper: &[] }
    }

    pub fn go(&self) -> Outcome {
        let bin = binary();
        let mut cmd = match self.wrapper.split_first() {
            Some((w, rest)) => {
                let mut c = Command::new(w);
                c.args(rest).arg(&bin);
                c
            }
            None => Command::new(&bin),
        };
        let root = repo_root();
        cmd.args(self.args)
            .current_dir(self.cwd.unwrap_or(&root))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in self.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap_or_else(|e| panic!("failed to spawn {}: {e}", bin.display()));

        // `TANTALISP_TEST_PREAMBLE=file`: definitions evaluated before every
        // program. For trying the suite against a userland prototype of a
        // phase (the records of §6 and §7 can be written as plain deftypes)
        // before the phase is in core.tlsp.
        let preamble = match std::env::var_os("TANTALISP_TEST_PREAMBLE") {
            Some(path) => std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("TANTALISP_TEST_PREAMBLE {}: {e}", PathBuf::from(&path).display())),
            None => String::new(),
        };
        let program = format!("{preamble}\n{}\n(println \"{DONE}\")\n", self.src);
        let mut stdin = child.stdin.take().expect("child stdin");
        // A child that dies early closes the pipe; that is its failure to report, not ours.
        let _ = stdin.write_all(program.as_bytes());
        drop(stdin);

        // Drain both pipes on threads: a program printing an infinite seq
        // would otherwise fill the pipe and never reach the timeout.
        let mut out_pipe = child.stdout.take().expect("child stdout");
        let mut err_pipe = child.stderr.take().expect("child stderr");
        let out_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out_pipe.read_to_end(&mut b);
            b
        });
        let err_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = err_pipe.read_to_end(&mut b);
            b
        });

        let deadline = Instant::now() + self.timeout;
        let mut timed_out = false;
        let status = loop {
            match child.try_wait().expect("wait for child") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().expect("reap killed child");
                }
                None => std::thread::sleep(Duration::from_millis(25)),
            }
        };
        let stdout = String::from_utf8_lossy(&out_t.join().expect("stdout reader")).into_owned();
        let stderr = String::from_utf8_lossy(&err_t.join().expect("stderr reader")).into_owned();
        Outcome { code: if timed_out { None } else { status.code() }, timed_out, stdout, stderr }
    }
}

pub fn run(src: &str) -> Outcome {
    Run::new(src).go()
}

// ---------------------------------------------------------------------------
// Assertions
// ---------------------------------------------------------------------------

/// The program runs to its end and prints exactly `expected`, one entry per
/// line. A crash, a hang or a trap is a failed assertion that says which.
#[track_caller]
pub fn prints(src: &str, expected: &[&str]) {
    prints_within(src, expected, DEFAULT_TIMEOUT);
}

#[track_caller]
pub fn prints_within(src: &str, expected: &[&str], timeout: Duration) {
    let out = Run { timeout, ..Run::new(src) }.go();
    check_lines(src, &out, expected);
}

#[track_caller]
pub fn check_lines(src: &str, out: &Outcome, expected: &[&str]) {
    let Some(lines) = out.lines() else {
        panic!("program did not run to its end: {}\n--- program ---\n{src}", out.describe());
    };
    let got: Vec<&str> = lines.iter().map(String::as_str).collect();
    if got != expected {
        let mut diff = String::new();
        for i in 0..got.len().max(expected.len()) {
            let g = got.get(i).copied().unwrap_or("<missing>");
            let e = expected.get(i).copied().unwrap_or("<nothing>");
            let mark = if g == e { "  " } else { "!!" };
            diff.push_str(&format!("{mark} line {:>2}: printed `{g}`, expected `{e}`\n", i + 1));
        }
        panic!("wrong output\n{diff}--- program ---\n{src}\n--- stderr ---\n{}", tail(&out.stderr));
    }
}

/// The program ends in a clean runtime or compile ERROR (exit code 1, not a
/// signal, not a hang) whose message contains every needle, case ignored.
/// Returns what was printed before the error.
#[track_caller]
pub fn traps(src: &str, needles: &[&str]) -> Vec<String> {
    traps_within(src, needles, DEFAULT_TIMEOUT)
}

#[track_caller]
pub fn traps_within(src: &str, needles: &[&str], timeout: Duration) -> Vec<String> {
    let out = Run { timeout, ..Run::new(src) }.go();
    assert!(
        out.code == Some(1),
        "expected a clean error (exit code 1), got: {}\n--- program ---\n{src}",
        out.describe()
    );
    assert!(
        !out.stdout.lines().any(is_done),
        "expected an error, but the program ran to its end\n--- program ---\n{src}\n--- stdout ---\n{}",
        tail(&out.stdout)
    );
    let msg = out.stderr.to_lowercase();
    for needle in needles {
        assert!(
            msg.contains(&needle.to_lowercase()),
            "the error does not mention `{needle}`\n--- program ---\n{src}\n--- stderr ---\n{}",
            tail(&out.stderr)
        );
    }
    out.stdout
        .lines()
        .filter(|l| !l.starts_with("Loaded standard library"))
        .map(str::to_string)
        .collect()
}

/// The program runs to its end, and the compiler says something (a warning or
/// a hint) that contains every needle, case ignored, on ONE diagnostic line.
#[track_caller]
pub fn diagnoses(src: &str, needles: &[&str]) -> Outcome {
    let out = run(src);
    assert!(out.lines().is_some(), "program did not run to its end: {}\n--- program ---\n{src}", out.describe());
    let diags = out.diagnostics();
    let hit = diags.iter().any(|d| {
        let d = d.to_lowercase();
        needles.iter().all(|n| d.contains(&n.to_lowercase()))
    });
    assert!(
        hit,
        "no diagnostic mentions all of {needles:?}\n--- program ---\n{src}\n--- diagnostics ---\n{}",
        if diags.is_empty() { "(none)".to_string() } else { diags.join("\n") }
    );
    out
}

/// The program runs to its end and the compiler says nothing at all.
#[track_caller]
pub fn silent(src: &str) {
    let out = run(src);
    assert!(out.lines().is_some(), "program did not run to its end: {}\n--- program ---\n{src}", out.describe());
    let diags = out.diagnostics();
    assert!(diags.is_empty(), "expected no diagnostics\n--- program ---\n{src}\n--- diagnostics ---\n{}", diags.join("\n"));
}

// ---------------------------------------------------------------------------
// Measurements
// ---------------------------------------------------------------------------

/// Run the program to its end and return its peak resident set size in bytes.
#[track_caller]
pub fn max_rss_bytes(src: &str, timeout: Duration) -> u64 {
    let flag = if cfg!(target_os = "macos") { "-l" } else { "-v" };
    let out = Run { timeout, wrapper: &["/usr/bin/time", flag], ..Run::new(src) }.go();
    assert!(out.lines().is_some(), "program did not run to its end: {}\n--- program ---\n{src}", out.describe());
    for line in out.stderr.lines() {
        let l = line.trim();
        // macOS: "  93163520  maximum resident set size" (bytes)
        if let Some(n) = l.strip_suffix("maximum resident set size") {
            return n.trim().parse().expect("rss bytes");
        }
        // GNU time: "Maximum resident set size (kbytes): 91234"
        if let Some(n) = l.strip_prefix("Maximum resident set size (kbytes):") {
            return n.trim().parse::<u64>().expect("rss kbytes") * 1024;
        }
    }
    panic!("no max RSS line from /usr/bin/time {flag}\n--- stderr ---\n{}", tail(&out.stderr));
}

static GC_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

/// Run the program to its end under `GC_DEBUG` and return the process's total
/// allocation COUNT. The count includes compiling the prelude (about eleven
/// million, steady to within a few hundred between runs), so it only means
/// something as a DIFFERENCE between two programs that differ in a number.
#[track_caller]
pub fn alloc_count(src: &str, timeout: Duration) -> u64 {
    // The monitor thread samples every 100 ms and the last sample before exit
    // is the only record, so the program idles (without allocating) at its end.
    let program = format!(
        "{src}\n(defn harness-idle [t0@Int] (if (< (- (nano-time) t0) 500000000) (recur t0) nil))\n(harness-idle (nano-time))"
    );
    // `gc_debug.log` lands in the working directory, so each run gets its own:
    // two levels under the repo root, where `../../prelude.tlsp` is still found.
    let dir = repo_root().join("target").join(format!(
        "lazy-gc-{}-{}",
        std::process::id(),
        GC_DIR_SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("create gc dir");
    let out = Run { timeout, env: &[("GC_DEBUG", "1")], cwd: Some(&dir), ..Run::new(&program) }.go();
    let log = std::fs::read_to_string(dir.join("gc_debug.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.lines().is_some(), "program did not run to its end: {}\n--- program ---\n{src}", out.describe());
    let last = log.lines().last().unwrap_or_else(|| panic!("empty gc_debug.log for\n{src}"));
    last.split_whitespace()
        .find_map(|w| w.strip_prefix("allocs="))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no allocs= in `{last}`"))
}

/// Parse the program's printed lines as integers (timings, counters).
#[track_caller]
pub fn printed_ints(src: &str, timeout: Duration) -> Vec<i64> {
    let out = Run { timeout, ..Run::new(src) }.go();
    let Some(lines) = out.lines() else {
        panic!("program did not run to its end: {}\n--- program ---\n{src}", out.describe());
    };
    lines
        .iter()
        .map(|l| l.trim().parse().unwrap_or_else(|_| panic!("`{l}` is not an integer\n--- program ---\n{src}")))
        .collect()
}

// ---------------------------------------------------------------------------
// Shared program fragments
// ---------------------------------------------------------------------------

/// Counting functions. `calls` counts `cinc`, `pcalls` counts `ceven?`.
pub const COUNTERS: &str = "
(def calls (atom 0))
(defn cinc [x] (swap! calls inc) (+ x 1))
(def pcalls (atom 0))
(defn ceven? [x] (swap! pcalls inc) (even? x))
";

/// `Src`: a user sequence type that reports HOW it was consumed. `steps`
/// counts `first`/`rest` calls on it (a cursor walk), `reductions` counts
/// calls of its `Reducible` row (a fused loop), and `items` counts the
/// elements that row handed to the reducing function. Its loop honours
/// `reduced` once that exists; before V4 it simply never sees one.
///
/// `Src` as defined here has no `lazy?` row, so a sequence function handed
/// one takes its EAGER arm (§5). The fusion tests use `LAZY_PROBE`.
pub const PROBE: &str = "
(def steps (atom 0))
(def reductions (atom 0))
(def items (atom 0))
(deftype Src [i@Int end@Int])
(extend-type Src (Seq Any)
  (first  [s] (do (swap! steps inc) (.i s)))
  (rest   [s] (do (swap! steps inc) (Src. (+ (.i s) 1) (.end s))))
  (empty? [s] (>= (.i s) (.end s))))
(extend-type Src (Seqable Any) (seq [s] s))
(defn src-loop [i@Int end@Int rf acc]
  (if (< i end)
    (do (swap! items inc) (recur (+ i 1) end rf (rf acc i)))
    acc))
(extend-type Src (Reducible Any)
  (reduce-internal [s rf init] (do (swap! reductions inc) (src-loop (.i s) (.end s) rf init))))
(defn probe-reset [] (reset! steps 0) (reset! reductions 0) (reset! items 0))
(defn probe [] (str \"steps=\" @steps \" reductions=\" @reductions))
";

/// `PROBE` with the one row that makes a user type a lazy seq (§6 "Choosing
/// the arm"): a sequence function handed a `Src` now answers a view.
pub const LAZY_PROBE: &str = "
(def steps (atom 0))
(def reductions (atom 0))
(def items (atom 0))
(deftype Src [i@Int end@Int])
(extend-type Src (Seq Any)
  (first  [s] (do (swap! steps inc) (.i s)))
  (rest   [s] (do (swap! steps inc) (Src. (+ (.i s) 1) (.end s))))
  (empty? [s] (>= (.i s) (.end s))))
(extend-type Src (Seqable Any) (seq [s] s))
(extend-type Src IsLazy (lazy? [s] true))
(defn src-loop [i@Int end@Int rf acc]
  (if (< i end)
    (do (swap! items inc) (recur (+ i 1) end rf (rf acc i)))
    acc))
(extend-type Src (Reducible Any)
  (reduce-internal [s rf init] (do (swap! reductions inc) (src-loop (.i s) (.end s) rf init))))
(defn probe-reset [] (reset! steps 0) (reset! reductions 0) (reset! items 0))
(defn probe [] (str \"steps=\" @steps \" reductions=\" @reductions))
";

/// `LAZY_PROBE` whose loop stops at a `reduced` value and unwraps it, as
/// every `Reducible` loop does from V4 on.
pub const PROBE_REDUCED: &str = "
(def steps (atom 0))
(def reductions (atom 0))
(def items (atom 0))
(deftype Src [i@Int end@Int])
(extend-type Src (Seq Any)
  (first  [s] (do (swap! steps inc) (.i s)))
  (rest   [s] (do (swap! steps inc) (Src. (+ (.i s) 1) (.end s))))
  (empty? [s] (>= (.i s) (.end s))))
(extend-type Src (Seqable Any) (seq [s] s))
(extend-type Src IsLazy (lazy? [s] true))
(defn src-loop [i@Int end@Int rf acc]
  (if (reduced? acc)
    (unreduced acc)
    (if (< i end)
      (do (swap! items inc) (recur (+ i 1) end rf (rf acc i)))
      acc)))
(extend-type Src (Reducible Any)
  (reduce-internal [s rf init] (do (swap! reductions inc) (src-loop (.i s) (.end s) rf init))))
(defn probe-reset [] (reset! steps 0) (reset! reductions 0) (reset! items 0))
(defn probe [] (str \"steps=\" @steps \" reductions=\" @reductions \" items=\" @items))
";

/// A hand-written cursor walk: one `empty?`, one `first`, one `rest` per
/// element. Like every consumer in the prelude it begins with `(seq coll)`:
/// `first`, `rest` and `empty?` asked of a VIEW each take a fresh seq of it
/// (§6), so a walk that skipped the `seq` would position a filter three times
/// on its first element.
pub const WALK: &str = "
(defn walk-sum-seq [s acc] (if (empty? s) acc (recur (rest s) (+ acc (first s)))))
(defn walk-sum [coll acc] (walk-sum-seq (seq coll) acc))
(defn walk-count-seq [s n@Int] (if (empty? s) n (recur (rest s) (+ n 1))))
(defn walk-count [coll n@Int] (walk-count-seq (seq coll) n))
";
