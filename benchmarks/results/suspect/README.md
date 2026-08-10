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
