# Suspect runs — measured on a throttled CPU, excluded from trends

These runs were saved while `pmset -g therm` reported `CPU_Speed_Limit` around
38–40 (the i9-9980HK capped near base clock instead of turbo), so every timing
in them is roughly 2x too slow. They are **not** code regressions.

`tbench report` globs `benchmarks/results/*.json` non-recursively, so keeping
them in this subdirectory removes them from the trend while preserving the data.

| file | label | geomean vs 2026-07-29 baseline |
|---|---|---|
| `2026-08-07_c907b58_dirty.json` | post-records-P5 | 2.00x |
| `2026-08-09_3a67c5d_dirty.json` | post-SP1 | 1.65x |
| `2026-08-09_b31b2f6.json` | post-SP3-arrays | 2.08x |

**How they were identified** (see `docs/benchmarking.md` §Diagnosing a regression):
the slowdown was uniform across 12 unrelated workloads (spread 1.25–1.30, from a
66 ns arithmetic loop to 6.6 ms of list crunching) and the scale factor wandered
between sessions — neither is possible for a code change. Confirmed conclusively
when `post-phase-B` (2026-08-09, *later* code) measured 1.06x against the same
baseline: the machine had recovered.

Root cause was sustained background load, including an orphaned
`chrome_crashpad_handler` spinning at ~270% for two days. Killing it moved
`CPU_Speed_Limit` from 38 to 62 immediately.

---

## Second batch (2026-08-10): turbo-bin theft with `CPU_Speed_Limit = 100`

| file | label | what's wrong |
|---|---|---|
| `2026-08-09_575a8e0_dirty.json` | post-phase-O | sum 167µs vs 114µs true (~1.4x); benchmarks inflated unevenly 1.0–1.5x |
| `2026-08-10_87ae46f_dirty.json` | post-phase-O-clean-cpu | same machine state recurring: sum 161.8µs; passed the throttle pre-flight because the flag never tripped |

These two produced the apparent "Phase O costs ~21%" regression. It was not
code: an interleaved, rotation-ordered, cooldown-gated A/B across all four
Phase O boundary commits (worktree builds, `--warmup 10 --iters 100`, 4
rounds) measured post-phase-B and all three Phase O commits **statistically
identical** — sum ~114µs, respec ~4.9µs, boyer ~2.55ms, browse ~5.0ms
everywhere.

The failure mode is new and defeats the existing defenses: **background load
lowers the achievable single-core turbo without tripping `CPU_Speed_Limit`**
(that day: a Photos library migration + StorageManagementService at ~45% CPU
combined, loadavg 2.4–3.1, flag at 100 throughout). Observed as a quantized
ladder on a bit-identical binary: 114µs → 136µs → 162µs, each step ≈×1.19
(turbo bins), wandering minute-to-minute. Because the load is intermittent
*within* a suite run, each benchmark catches a different turbo state and the
per-benchmark ratios look **selective** — sum read 1.42× "regressed" while
div2 read 1.03× "untouched", despite being nearly identical tail-recursive
Int loops — so the uniformity test passes falsely. Two sessions agreeing
(167 vs 162) was the same load recurring, not reproducibility.

Lesson: gate on `vm.loadavg` (1-min < ~1.5) and a clean `ps` top-consumers
check **in addition to** `CPU_Speed_Limit = 100`; the only trustworthy
comparison remains interleaved same-session A/B. See `docs/benchmarking.md`.

---

## Third entry (2026-08-10): a truthful record of a regressed commit

| file | label | what's wrong |
|---|---|---|
| `2026-08-10_0c8cc18.json` | post-phase-S | machine state was FINE (probe-verified); the CODE was not — fib 386ms (160×) from the baked-in-PrimOp fix attempt (`120d8ed`), reverted same day (`e0f194d`) |

Different failure mode from the batches above: the measurement is honest,
but the commit it measured was broken and never survived. Kept here rather
than in the trend so the chain-linked history tracks the branch's real
lineage. Two lessons it taught: (1) the benchmark suite's correctness+perf
gate catches what a 900-test unit suite cannot — this run is HOW the fib
regression was found; (2) the A/B that had cleared the commit was trusting
a stale worktree binary — **fingerprint A/B binaries behaviorally** (run a
probe program whose result distinguishes the commits) before believing a
verdict. The fast-state calibration probe (`sum` ≤ 120µs on this machine)
is now the gate for recording runs.
