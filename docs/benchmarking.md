# Benchmarking runbook

How to run tantalisp's benchmarks, save results, regenerate the HTML report,
and — the part that costs the most time when you get it wrong — tell a real
regression apart from a throttled laptop.

**Related docs, so you know where to look:**

| Doc | Covers | Status |
|---|---|---|
| `benchmarks/README.md` | Reference: suite layout, `bench.toml`, the driver line protocol, adding a benchmark | Current |
| `proposals/benchmark-harness.md` | Why the harness is built this way | Design |
| **this file** | Operational workflow: running, saving, reporting, diagnosing | Current |
| `benchmarks/BENCHMARKS.md` | The old `run_gabriel.sh` flow | **Stale** — process-level wall-clock timing that mostly measured startup. Don't use. |

---

## Prerequisites

```bash
cargo build --release          # the harness REFUSES to run without a release build
```

Rival implementations are optional and auto-detected; a missing binary is
skipped with a visible note, never an error.

```bash
brew install clojure racket sbcl chezscheme      # macOS
```

---

## Check the answers first

```bash
cargo test --test benchmark_results -- --test-threads=1
```

One test per benchmark in `benchmarks/suite`: it runs the benchmark under the
timing driver, in the real binary, and compares what it prints after
`bench:result` with `expected` in its `bench.toml`. A benchmark that answers
wrong has no timing worth recording, and the suite reports that only after it
has spent the time measuring it. A benchmark added to the suite without a line
in `tests/benchmark_results.rs` fails `every_benchmark_in_the_suite_has_a_test`.

---

## The three commands you actually use

```bash
# 1. Quick local check — no file written
cargo run -p tbench --release -- run --bench fib,tak

# 2. Record a run into the git-committed history
cargo run -p tbench --release -- run --save --label post-SP3-arrays

# 3. Regenerate the trend table + HTML report over the whole history
cargo run -p tbench --release -- report --html --include-dirty
```

That third command is the one with a trap in it. See below.

---

## Gotcha 1: `--include-dirty` is almost always what you want

`report` **excludes runs saved from a dirty worktree by default**, and most of
the saved history is dirty. Without the flag the report silently collapses to
the handful of clean runs — as of 2026-08-09, exactly one — and every chart
becomes a single point with no trend.

```bash
cargo run -p tbench --release -- report --html                  # ← 1 run. Not what you want.
cargo run -p tbench --release -- report --html --include-dirty  # ← the real history
```

**What "dirty" means, and what it does not.** The flag records that
`git status` was non-empty when the run was saved. It is **provenance, not
performance** — a dirty run is not slower, and the flag does not affect timing
in any way. The only thing you lose is the ability to reconstruct exactly which
source produced the numbers, which is why the default filter is conservative.
For trend-watching, include them.

## Gotcha 2: results are filtered to the current machine

Runs from other hosts are excluded by default, because timings aren't
comparable across hardware. `--machine-any` overrides it; there is rarely a
good reason to.

## Gotcha 3: a throttled CPU — now enforced by the harness

**As of 2026-08-10 `tbench run --save` pre-flights this for you**: it reads
`CPU_Speed_Limit` before the first benchmark and again after the last, records
both in the run's `env` block, and **refuses to save** when the machine was
throttled at the start. `--force` overrides the refusal but stamps the run
`suspect`, and `report` excludes suspect runs from trends by default (see
§Command reference). Two readings rather than one because a long suite heats
the machine under itself — a run can start clean and finish capped, which is
just as disqualifying and can only be caught afterwards.

You can still check by hand, and should before a session that matters:

```bash
pmset -g therm        # macOS
```

```
CPU_Speed_Limit  = 100     ← good, measure away
CPU_Speed_Limit  = 40      ← every number you record will be ~2x too slow
```

On Intel MacBooks this drops well below 100 under thermal or power-delivery
pressure — **including while on AC power with a full battery and no thermal
warning recorded**. It persists for hours, so it is not something you can
average away by running twice.

A worked example from this repo, 2026-08-09: three consecutive saved runs
(`post-records-P5`, `post-SP1`, `post-SP3-arrays`) all came in ~2× slower than
the July baseline and read, at a glance, as a catastrophic regression from the
records/protocols series. `pmset -g therm` reported `CPU_Speed_Limit = 40`.
The i9-9980HK runs 2.4 GHz base against 5.0 GHz max turbo, so a 40% cap lands
almost exactly on the observed factor. See §Diagnosing a regression for how the
data itself gives the same answer. Those three runs now live in
`benchmarks/results/suspect/` with a README explaining them; the pre-flight gate
exists so a fourth never joins them.

Root cause that time was sustained background load, including an orphaned
`chrome_crashpad_handler` spinning at ~270% for two days — killing it moved the
limit from 38 to 62 immediately. Load, not a thermal soak: recovery took
minutes, not an afternoon.

**Also worth doing before a run that matters**: close other work, don't run it
over a build, and prefer mains power. Benchmarks run sequentially by design —
the harness never parallelizes — so background load lands directly in your
numbers.

## Gotcha 4: `CPU_Speed_Limit = 100` is NOT sufficient — turbo-bin theft

Found 2026-08-10, and it defeated every defense above: **background load
lowers the achievable single-core turbo without ever tripping the throttle
flag.** A Photos library migration (`photolibraryd` + `Photos.Migration` +
`StorageManagementService`, ~45% CPU combined, loadavg 2.4–3.1) produced a
quantized slowdown ladder on a bit-identical binary — `sum` at 114µs → 136µs
→ 162µs, each step ≈×1.19 (turbo bins), wandering minute-to-minute — with
`CPU_Speed_Limit = 100` the whole time.

Three ways it evades the earlier tests:

1. **It beats the uniformity test.** The load is intermittent *within* a
   suite run, so each benchmark catches a different turbo state and the
   ratios look selective. The fake "Phase O regression" read sum 1.42× /
   div2 1.03× — two nearly identical tail-recursive Int loops.
2. **It beats cross-session reproducibility.** Two runs a day apart agreed
   (167µs, 162µs) because the same background load recurred.
3. **It beats the pre-flight gate.** The flag genuinely read 100 before and
   after.

**Before any run that matters, in addition to `pmset -g therm`:**

```bash
sysctl -n vm.loadavg                       # want 1-min < ~1.5
ps -Ao pid,pcpu,comm | sort -k2 -rn | head # no consumer above ~10%
```

The harness records `load_avg_1m` in each run's `env` block but does not yet
gate on it — worth adding to the `--save` pre-flight. Until then the only
trustworthy comparison is the interleaved same-session A/B (worktree builds
of both commits, alternating rounds, cooldown-gated), which is how the fake
regression was disproven: all four Phase O boundary commits measured
identical once actually compared side by side.

---

## Saving a run

```bash
cargo run -p tbench --release -- run --save --label post-SP3-arrays
```

Writes `benchmarks/results/<date>_<commit>[_dirty].json` containing the commit,
the machine description, and every raw sample. **These are committed to git** —
the repo is its own performance history, so a saved run is a permanent record.

Label conventions in use: `post-<phase>` at phase boundaries (`post-SP1`,
`post-records-P5`), `before-<change>`/`after-<change>` for a targeted A/B, and
`full-matrix-<what>` when rivals are included.

Save at phase boundaries and at pause gates — not every commit. A run that
can't be attributed to a change is noise in the history.

---

## Cross-implementation comparison

The report's cross-implementation panel renders **only when the newest run
contains ≥2 implementations**; otherwise it shows a placeholder. If the panel
has gone blank, the newest run was tantalisp-only:

```bash
cargo run -p tbench --release -- run --impl tantalisp,clojure,racket,sbcl,chez \
    --save --label full-matrix-post-SP3
```

---

## Reading the trend table

```
date        commit    label              div2      fib   ...   vs prev  cumulative
2026-07-29  b3f7fbc   post-typed-coll  113.9µs  2.26ms         1.09x/12      4.82x
2026-08-07  c907b58   post-records-P5  227.9µs  4.91ms         0.50x/12      2.41x
```

- **`vs prev`** — speedup over the previous run; `>1` is faster. The `/n` is how
  many benchmarks the comparison was computed from.
- **`cumulative`** — those links multiplied (chain-linked), so *adding* a
  benchmark later doesn't erase the history that predates it.
- A dash means the benchmark didn't exist, was skipped (`status = "broken:…"` in
  `bench.toml`), or **failed its correctness gate** — every iteration's result
  is checked against `expected`, and a wrong answer produces no samples rather
  than a fast-looking measurement.

---

## A FAILED or TIMEOUT row

The harness prints the program's last five stderr lines and its last stdout
line under the row (since 2026-09-24), so a crash says "stack overflow", a
compile error names itself, and a hang shows where the driver protocol
stopped (`bench:warmup` = never finished the first call). Read those before
anything else — the three Gabriel programs that "broke" between 2026-08-12
and 2026-09-24 were the programs, not the compiler (phase 2 nil-punning).

## Diagnosing a regression

Before attributing a slowdown to code, apply the **uniformity test**. Compute
each benchmark's ratio against a known-good baseline run:

- **Tightly clustered ratios across unrelated workloads → the machine.** No code
  change slows a 66 ns arithmetic loop and a 6.6 ms list-crunching benchmark by
  the same factor. Real regressions are selective; clock rate is not.
- **A scale factor that wanders between sessions → the machine.** If run B is
  2.00× the baseline, run C is 1.65×, and run D is 2.08×, no sequence of commits
  explains it: that would require one change to speed *everything* up 20% and
  the next to slow *everything* down 26%.
- **Widening spread → real code signal**, even through a throttled machine.

To see code effects underneath a clock change, **normalize each run by its own
geometric mean**. A pure clock change leaves every normalized cell at 1.00;
whatever deviates is structural. The 2026-08-09 data, normalized this way:

```
             aug07     SP1     SP3    SP1→SP3
boyer         0.96    0.93    0.72      0.78     ← relatively faster
browse        1.01    1.02    0.82      0.81
...
tak           1.06    1.11    1.24      1.12     ← relatively slower
takl          0.89    0.96    1.17      1.22
normalized spread   1.30    1.25    1.71
```

The uniform 2× was the machine; the spread widening from 1.25 to 1.71 was not,
and is the part worth investigating.

**The clean way to settle it**: run both commits back-to-back **in one session**,
so the machine factor is held constant and cancels.

Two caveats on that, learned the same day:

- It only cancels a **stable** machine factor. If load is fluctuating — a build
  running, a browser helper spinning — the two runs see different conditions and
  the cancellation is partial. Quiesce first (below), then measure.
- Under any doubt, run **A, B, A again**. If the two A measurements agree, B is
  trustworthy; if they don't, the machine moved under you and the comparison is
  void. The harness doesn't interleave runs, so this is a manual discipline.

**Quiescing checklist** — the 2026-08-09 throttle turned out to be load, not a
thermal soak, so this matters more than waiting:

```bash
ps -Ao pid,pcpu,comm | sort -k2 -rn | head       # anything above a few % is a problem
pmset -g therm | grep CPU_Speed_Limit            # poll until it reads 100
```

Close browsers, let builds finish, and watch for runaway helpers — a spinning
`chrome_crashpad_handler` was burning 256% of a CPU during the bad runs. Recovery
after the load drops takes a minute or two, not an afternoon.

```bash
git worktree add /tmp/bench-a <commit-a> && (cd /tmp/bench-a && cargo build --release)
# run each, --save with distinguishing labels, then:
cargo run -p tbench --release -- compare <label-a> <label-b>
```

`compare` accepts a file path, a label, a commit prefix, or a bare filename.

---

## Command reference

```bash
tbench list                                   # discovered benchmarks
tbench run [--bench a,b] [--suite S] [--impl tantalisp,clojure,...]
           [--warmup N] [--iters N] [--save] [--label L] [--force]
tbench compare <run-a> <run-b>                # path | label | commit prefix
tbench report [--last N] [--html] [--include-dirty] [--include-suspect]
              [--machine-any]
```

`--force` saves despite a throttled CPU (the run is still stamped `suspect`).
`--include-suspect` brings such runs back into the report, marked with a `!`
and listed with their reason underneath the table.

**The two exclusions mean different things.** `dirty` is *provenance* — the
numbers are real, you just can't reproduce the source that produced them.
`suspect` means the numbers themselves are wrong. That's why `--include-dirty`
is routine and `--include-suspect` should be rare.

All invoked as `cargo run -p tbench --release -- <command>`.

---

## Troubleshooting

| Symptom | Cause |
|---|---|
| "refuses to run" | No release build — `cargo build --release` |
| Report has one data point | Missing `--include-dirty` |
| Cross-impl panel is a placeholder | Newest run has only one implementation |
| A benchmark shows `—` | Didn't exist, marked `broken:` in `bench.toml`, or failed its `expected` gate |
| A rival is missing silently | Binary not on `PATH` — by design, printed as a note |
| Everything is ~2× slow | `pmset -g therm` — check `CPU_Speed_Limit` |
| `run --save` refuses with "CPU is throttled" | Working as intended — quiesce the machine, or `--force` if you accept suspect data |
| A run is missing and isn't dirty | It may be `suspect`; `--include-suspect` to see it and its reason |
| Runs vanish from the trend | Saved on a different host; `--machine-any` to confirm |
