# Tantalisp Benchmarks

Benchmark suite and harness for tracking tantalisp's performance over time and
comparing it against other Lisps. Design rationale: `proposals/benchmark-harness.md`.

> The old `run_gabriel.sh` + `gabriel/` layout is **deprecated** (its process-level
> wall-clock timing measured mostly startup, not benchmarks) and will be removed;
> use `tbench` below.

## Prerequisites

**Required:**

- Rust toolchain (the harness is the `tbench` cargo workspace member)
- A release build of tantalisp — the harness refuses to run without it:

  ```bash
  cargo build --release
  ```

**Optional — rival implementations** (auto-detected; missing ones are skipped
with a visible note, never an error):

| Implementation | Binary looked up | macOS install |
|---|---|---|
| Clojure | `clojure` | `brew install clojure` |
| Racket | `racket` | `brew install racket` |
| SBCL | `sbcl` | `brew install sbcl` |
| Chez Scheme | `chez` | `brew install chezscheme` |

No other tools are needed: timing happens inside each implementation
(`(nano-time)` in tantalisp, `System/nanoTime` in Clojure, etc.), charts are
self-contained SVG — no gnuplot, no Python.

## Usage

```bash
cargo run -p tbench --release -- list                  # discovered benchmarks
cargo run -p tbench --release -- run                   # tantalisp only (default)
cargo run -p tbench --release -- run --impl tantalisp,clojure,racket,sbcl
cargo run -p tbench --release -- run --bench fib,tak --iters 20
cargo run -p tbench --release -- run --save --label "before-tco"
cargo run -p tbench --release -- compare <run-a> <run-b>   # by path, label, or commit
cargo run -p tbench --release -- report                # trend table across saved runs
cargo run -p tbench --release -- report --html         # benchmarks/results/report.html
```

Benchmarks run sequentially (never in parallel) for timing accuracy; avoid
heavy background work on the machine while measuring.

> **Operational workflow — `docs/benchmarking.md`.** This README is the
> reference (layout, `bench.toml`, the driver protocol, adding a benchmark);
> the runbook covers saving runs, regenerating the report, and diagnosing a
> regression. Two traps it documents and this page doesn't: `report` **drops
> dirty runs by default** (most of the saved history is dirty, so
> `--include-dirty` is nearly always wanted), and a throttled CPU
> (`pmset -g therm` → `CPU_Speed_Limit`) silently doubles every number.

## Layout

```
benchmarks/
  suite/<name>/          one dir per benchmark
    <name>.tlsp          tantalisp impl: defs + a zero-arg (def main (fn [] ...))
    <name>.clj/.rkt/...  rival impls, same workload + params, also defining main
    bench.toml           metadata: expected result (hard gate), warmup/iters,
                         timeout, tags, status ("broken:<reason>" = skipped visibly)
  drivers/               per-language self-timing driver templates, appended to the
                         benchmark file by the harness (%WARMUP%/%ITERS% substituted)
  results/               one JSON per --save run (commit, machine, raw samples) —
                         committed to git: the repo is its own performance history
```

The drivers print a line protocol the harness parses: marker lines
`bench:warmup` / `bench:iters` / `bench:result`, each followed by bare values
one per line. Every iteration's result is verified against `expected` in
`bench.toml` — a wrong answer fails the run.

## Adding a benchmark

1. `mkdir benchmarks/suite/mybench`, write `mybench.tlsp` with a `main` thunk.
2. Add `bench.toml` (copy an existing one; set `expected` to the verified result).
3. Optionally add rival implementations with the same workload and parameters.
4. `cargo run -p tbench --release -- run --bench mybench`
