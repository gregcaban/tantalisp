# Benchmark Harness: Design Proposal

**Status:** Draft for review (2026-07-23)
**Goal:** Benchmarks that drive development, YJIT-style — not a one-off comparison table.

## 1. Motivation and North Star

The Ruby YJIT team's workflow is the model worth copying:

1. **A curated benchmark suite is the definition of "faster".** Every optimization is
   justified by its effect on the suite; every regression is caught by it.
2. **Results are tracked per-commit over time**, so the performance history of the
   project is a first-class artifact (their public dashboard: speed.yjit.org).
3. **Headline metrics are simple and stable** — geometric-mean speedup over a baseline
   interpreter — so progress is communicable in one number.
4. **The suite graduates from microbenchmarks to real programs.** YJIT's headline
   benchmarks are things like `railsbench` and `liquid-render`, not fib. We can't do
   that yet (we barely have strings), but the harness should be shaped so that bigger
   programs slot in later without redesign.

For tantalisp specifically there are two distinct questions the harness must answer,
and they need different comparisons:

- **"Are we getting faster?"** — tantalisp vs. its own history, and JIT vs. its own
  interpreter mode. This is the YJIT-style inner loop and the primary purpose.
- **"Where do we stand?"** — tantalisp vs. Clojure (the semantic north star), SBCL
  (the Lisp speed ceiling), and Scheme compilers (nearest architectural relatives).
  This is orientation, run occasionally, not on every commit.

## 2. What We Have Today, and Why It's Not Good Enough

`benchmarks/run_gabriel.sh` + 6 `.tlsp` files (tak, takl, div2, triang, fib, sum) with
Scheme/CL/Clojure counterparts. Problems, in decreasing order of severity:

1. **It measures startup, not benchmarks.** The script times the whole process with
   wall-clock. The stale `gabriel_results.csv` makes this embarrassingly visible:
   Racket scores 345–356 ms on *every* benchmark and Clojure 875–925 ms on *every*
   benchmark — those are their process/JVM startup times, with the actual workload as
   noise on top. Tantalisp's numbers likewise include prelude load and JIT compile of
   the whole file.
2. **No history.** The CSV is overwritten each run; there is no record tied to a
   commit, so it cannot detect regressions or show progress.
3. **No warmup / compile-run separation.** For a JIT with runtime re-specialization,
   first-iteration and steady-state times are different quantities and both are
   interesting. The current rig can't see either.
4. **Weak statistics.** Mean of 5 process runs, no variance, no outlier handling.
5. **Loose correctness checking.** Expected results live only in a summary table in
   the README; the script doesn't fail on a wrong answer.
6. **Bash.** Fine for what it was; too little structure for where we want to go.

### 2.1 Fresh snapshot (2026-07-23)

Re-ran everything on `feat/type-vs-representation` (release build). Findings:

- **All six benchmarks now run and produce correct results** — including TAKL and
  DIV2, which the script *hardcodes as skipped* (lines ~296–309, citing the segfault
  and stack-overflow bugs that CLAUDE.md marks fixed). The rig is stale relative to
  the compiler.
- **JIT wall-clock times, 3 runs each:** tak 0.47–0.49 s, takl 0.49–0.52 s,
  div2 0.42–0.44 s, triang 0.46–0.49 s, fib 0.43–0.49 s, sum 0.43–0.45 s.
- **Empty-file baseline: 0.45–0.58 s.** Every benchmark lands in the same band as an
  empty program — the timings are ~100 % prelude-load + JIT-compile floor; the actual
  workloads (fib(30)'s ~2.7 M calls vs. triang's trivial loop) are invisible. Flaw #1
  above, confirmed empirically. Comparing against the stale CSV (fib "1188 ms" then
  vs. ~460 ms now) is therefore meaningless — both numbers mostly measure different
  amounts of startup.
- **Interpreter mode is completely broken for prelude-dependent files:** every run
  fails instantly with `Error: Undefined variable: in-ns` — `prelude.tlsp` opens with
  `(in-ns core)` and the evaluator doesn't implement `in-ns`. So the
  interpreter-as-baseline plan (§3.3) has a prerequisite (see §5 step 2a).
- Rivals installed on this machine: racket, chicken (`csc`), clojure; sbcl absent.
  `hyperfine` is available if we ever want process-level cross-checks.

## 3. Design Overview

Three layers, each independently useful:

```
┌─────────────────────────────────────────────────────────┐
│  Layer 3: results store + compare/report                │
│  benchmarks/results/*.json  ·  tbench compare/report    │
├─────────────────────────────────────────────────────────┤
│  Layer 2: harness — `tbench` (Rust, workspace member)   │
│  suite discovery · orchestration · stats · rivals       │
├─────────────────────────────────────────────────────────┤
│  Layer 1: in-process timing                             │
│  self-timing driver scripts — tantalisp AND rivals      │
└─────────────────────────────────────────────────────────┘
```

The key protocol decision that fixes flaw #1: **every implementation times itself
in-process and reports structured results on stdout; the harness never times a
process.** Startup, prelude load, and JVM warmup are excluded by construction (and
startup can be *separately* reported, because it is occasionally interesting — just
never conflated with benchmark time).

### 3.1 Layer 1a: tantalisp times itself, in tantalisp

Tantalisp uses the **same self-timing-driver protocol as every rival** (§3.2) — no
special `--bench` mode in the binary. (An earlier draft had a `--bench` flag with
Rust-side instrumentation; review killed it: less consistent, more invasive, and its
per-iteration `eval_form` overhead needed an ugly `t_floor` correction. The
in-language driver dissolves that caveat — the timing loop calls `(main)` as a plain
compiled call, so steady-state iterations are pure native execution.)

**Benchmark file convention:** the file defines its workload as a zero-arg thunk named
`main`:

```lisp
;; benchmarks/suite/fib/fib.tlsp
(def fib (fn [x] (if (<= x 1) 1 (+ (fib (- x 1)) (fib (- x 2))))))
(def main (fn [] (fib 30)))
```

**Driver:** `benchmarks/drivers/driver.tlsp`, templated by the harness (warmup/iters
substituted textually) and *concatenated* after the benchmark file into a temp file,
since `--file` takes a single file. Sketch:

```lisp
;; appended by the harness; %WARMUP% / %ITERS% substituted
(def bench-loop (fn [n]
  (if (<= n 0)
    nil
    (do
      (let [t0 (nano-time)
            r (main)
            t1 (nano-time)]
        (println (- t1 t0)))
      (bench-loop (- n 1))))))
(println "bench:warmup")
(bench-loop %WARMUP%)
(println "bench:iters")
(bench-loop %ITERS%)
(println "bench:result")
(println (main))
```

**Verified working (2026-07-23)** against the current compiler with the `(nano-time)`
primitive in place: fib(25) reports ~0.4 ms per iteration — cleanly resolved against
the ~450 ms process floor that drowned the old rig. Protocol note: `println` is
single-argument (no string concat yet), so the line protocol is *marker lines*
(`bench:warmup` / `bench:iters` / `bench:result`) followed by bare values, one per
line, rather than `key value` pairs; the parser treats markers as section switches
and ignores anything else (e.g. the prelude banner, the final REPL result echo).

**What the binary needs (the only language/runtime change):**

- A `(nano-time)` primitive returning monotonic nanoseconds as an Int — one runtime
  function in the style of the existing `runtime_*` FFI helpers, registered as a
  PrimOp typed `() -> Int`. Also generally useful for interactive work.
- `println` able to print the driver's lines (believed working; verify).
- A `--quiet` flag (or bench-driver convention) so the prelude's
  "Loaded standard library" line goes to stderr, keeping stdout protocol-clean.

**What this measures vs. the old draft:** per-iteration warmup curve and steady-state
times, same as before, but with zero harness overhead in the timed region. The
startup/compile split is no longer observable from inside (code can't time what ran
before it was compiled); instead the harness records total process wall-clock, and
`process_wall − driver_reported_total ≈ startup + prelude + compile`. Coarse but
sufficient for v1; a dedicated compile-time metric can return later if wanted.

`--interpreter` runs the identical concatenated file, giving the interpreter baseline
with zero extra protocol (once bug #12, `in-ns`, is fixed — or via prelude-free
benchmark files).

### 3.2 Layer 1b: rival implementations

Same protocol, implemented as a per-language self-timing shim. Each rival benchmark
file defines `main` (or equivalent); a shared per-language driver runs warmup + iters
in-process and prints the same line protocol (marker lines `bench:warmup` /
`bench:iters` / `bench:result`, each followed by bare values one per line — chosen
over JSON because the tantalisp driver can't build strings yet, and lines are simpler
in Scheme/CL anyway):

- **Clojure:** driver script using `System/nanoTime` around `(main)` in a loop,
  invoked via `clojure -M`. Warmup iterations let the JVM's JIT warm up — this is the
  fair comparison the old rig couldn't make. (criterium is nicer but adds a dep;
  a 15-line driver is enough for v1.)
- **SBCL:** `get-internal-real-time` loop, `sbcl --script driver.lisp bench.lisp`.
  Benchmarks compiled with `(compile-file)` semantics (script mode compiles to
  native anyway under default settings).
- **Racket / Chez / Chicken:** `current-inexact-monotonic-milliseconds` (Racket) /
  `current-time` (Chez) loop. Chicken via `csc`-compiled binary that self-times.
  Start with Racket (installed everywhere); Chez/Chicken are drop-in later since the
  driver protocol is per-language anyway.

Rivals are **optional and auto-detected**; their absence never fails a run.

### 3.3 Layer 2: the `tbench` harness

A new small crate, `tools/tbench`, in a cargo workspace with the main crate. (Keeping
it out of the main crate means no LLVM link for the harness and clean separation; the
workspace change is mechanical.)

**Suite layout** (replaces the flat `gabriel/` dir):

```
benchmarks/
  suite/
    fib/
      bench.toml          # metadata
      fib.tlsp            # tantalisp implementation
      fib.clj             # rivals, present as available
      fib.lisp
      fib.rkt
    tak/ ...
    takl/ ...
  results/                # layer 3, committed to git
  drivers/                # per-language self-timing shims
```

**`bench.toml`:**

```toml
name = "fib"
tags = ["gabriel", "recursion", "int"]
expected = "1346269"          # hard verification — wrong result fails the run
warmup = 3                    # per-benchmark override of harness defaults
iters = 10
timeout_secs = 120
status = "ok"                 # or "broken:<reason>" — known-broken benchmarks are
                              # skipped-but-reported, keeping them visible (div2/TCO)
```

**CLI:**

```
tbench run [--suite gabriel] [--bench fib,tak] [--impl tantalisp,interp,clojure]
           [--save] [--label "before-tco"]
tbench compare <run-a> <run-b>       # runs by file, label, or commit
tbench report [--last N]             # trend table/chart across saved runs
tbench list
```

Default `--impl` is `tantalisp,interp` — the inner-loop comparison, fast, no external
deps. Rival runs are explicit opt-in. **Caveat (from §2.1):** the interpreter can't
currently load the prelude (`in-ns` unimplemented in the evaluator), so the `interp`
baseline is blocked until that's fixed (§5 step 2a); until then the default degrades
to `tantalisp` only.

**Statistics.** Per benchmark we keep all iteration samples and report:
**min** (headline — least noise-contaminated estimate of true cost, standard for
in-process microbenchmarks), median, mean±stddev, and iteration count. The warmup
curve is stored but summarized as `first_iter / steady_min` ("warmup ratio").
Cross-benchmark aggregate: **geometric mean of speedup vs. the interpreter baseline**
(and vs. any rival present). Runs happen sequentially, never in parallel.

**Correctness is a hard gate.** A result mismatching `expected` marks the benchmark
FAILED in red and the run exits non-zero (a benchmark suite that quietly benchmarks
wrong answers is worse than none — and our history includes exactly such bugs, e.g.
TAKL's old segfault).

### 3.4 Layer 3: results store, comparison, regression detection

Every `tbench run --save` writes one self-contained JSON file:

```
benchmarks/results/2026-07-23_a1b2c3d_dirty.json
```

containing: schema version, timestamp, git commit + dirty flag, optional label,
machine fingerprint (host, OS, CPU model, core count), rustc/LLVM versions, harness
defaults, and the full per-benchmark sample arrays for every implementation run.
Raw samples, not just summaries — future analyses shouldn't be limited by what v1
thought to summarize. These files are **committed to git**: they're small (a few KB),
and the repo becomes its own performance database — `tbench report` can reconstruct
the whole performance history from a checkout, no external infrastructure.

**Visualization** (`tbench report --html`, requested 2026-07-23): numbers alone
aren't the deliverable — the report generates a self-contained HTML file (inline
SVG/CSS, zero external assets, works offline) with the two standard views from the
compiler-benchmarking literature:

1. **Tantalisp vs. its own history** — one line per benchmark, x = run (commit,
   chronological), y = steady-state time, YJIT-dashboard style. Plus a headline
   geomean-speedup-vs-first-tracked-run line. This is the "are we getting faster"
   view, drawn from the committed `results/*.json` history.
2. **Tantalisp vs. other implementations** — grouped bar chart per benchmark,
   *normalized* to a chosen baseline (default: tantalisp = 1.0, bars show relative
   speed as in most compiler papers), min–max whiskers from the per-iteration
   samples, a geomean summary group, and a log y-axis when spreads exceed ~10×.
   Absolute-time table alongside, since normalized-only charts hide magnitudes.

Terminal output stays the default; `--html` writes `benchmarks/results/report.html`
(git-ignored — regenerable from the JSON) and prints its path.

`tbench compare a b` prints per-benchmark deltas with a significance guard (flag a
regression only when the delta exceeds noise, e.g. new-min vs old-min differs by >5 %
*and* the ranges don't overlap). This is the building block for a later
`tbench check` CI/pre-commit gate — deliberately not in v1, because until we know our
run-to-run variance a gate would only cry wolf.

## 4. Suite Content

**v1 (port existing):** tak, takl, triang, fib, sum — plus div2 registered as
`status = "broken:no-TCO"` so the suite itself documents the known bug instead of
hiding it. Params bumped where today's compiler made old params trivial (e.g. div2's
1M no longer overflows only because frames got leaner — the honest param is bigger).

**v1.1 (new microbenchmarks targeting current work):** the M1–M3 specialization
machinery is exactly what benchmarks should be pointing at:

- `sumf` — `(reduce + 0.0 (list ...))` float/numeric-tower path
- `mapfilter` — HOF pipeline over lists (specialization through indirect calls)
- `respec` — a benchmark that deliberately triggers runtime re-specialization,
  where the *warmup curve* is the interesting output

**Later (north star, tracked but not built now):** bigger programs as features land —
DERIV/BROWSE/BOYER from Gabriel once symbols/assoc mature, and eventually non-toy
programs (a JSON parser, a tiny interpreter, a ray tracer on floats) in the spirit of
yjit-bench's headliners. The suite layout above needs no changes to accommodate them.

## 5. Implementation Plan

Ordered, each step landing green:

1. **Snapshot with the old rig** (done as part of this proposal — §2.1) so the new
   harness has a before-picture.
2. **`(nano-time)` primitive + driver.tlsp** — the runtime helper, PrimOp
   registration, and a proof that the timing driver compiles and emits clean
   `bench:*` lines under the current compiler (both the concatenation trick and
   `println` behavior verified here). Tests: primitive returns monotonically
   increasing Ints; driver on a trivial benchmark produces parseable lines.
   2a. **Unblock the interpreter baseline:** implement `in-ns` (and whatever else the
   prelude needs) in the evaluator — today `--interpreter` fails on
   `Error: Undefined variable: in-ns` before evaluating anything. If that rabbit hole
   is deep, fallback: benchmarks carry no prelude dependency (each file self-contained)
   so both backends can run them; the Gabriel set only uses core special forms anyway.
3. **Workspace + `tools/tbench` crate**: suite discovery, `run` for
   tantalisp+interp, stats, table output, `--save` JSON.
4. **Port the suite** to `benchmarks/suite/` layout with `bench.toml`s; delete the
   old flat layout + `run_gabriel.sh` once parity is confirmed.
5. **`tbench compare` + `report`.**
6. **Rival drivers** (Clojure first, then SBCL, then Racket), each with its shim in
   `benchmarks/drivers/`.
7. **New microbenchmarks** (sumf, mapfilter, respec).

Steps 2–5 are the useful core; 6–7 can trail.

## 6. Open Questions

1. **Committing results of dirty worktrees** — proposal: allowed but stamped
   `_dirty`, and `tbench report` excludes dirty runs from trend lines by default.
2. **Machine normalization** — results from different machines aren't comparable;
   v1 just records the fingerprint and `report` filters to the current machine.
   Fine until there's more than one dev machine.
3. **Timer overhead** — `(nano-time)` is a PrimOp→FFI call; its cost sits inside
   every timed span. Negligible for benchmarks that run ≥ milliseconds (all of ours);
   if we ever add sub-microsecond benchmarks, the driver should time a batch of
   calls per sample instead.
4. **Compile-time metric** — with self-timing drivers, per-benchmark compile time is
   only observable as `process_wall − driver_total` (includes startup + prelude).
   If tracking pure compile time per commit becomes important (it might — it's a JIT),
   revisit a dedicated mode then.
