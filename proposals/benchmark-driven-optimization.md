# Benchmark Findings: Where the Time Goes, and What To Do About It

**Status:** Additive lab book — each iteration appends; earlier entries are left
as written even where later iterations supersede them.

---

# Iteration 1 (2026-07-23) — first full matrix + three-tax autopsy

**Status:** Findings + proposed direction (2026-07-23), from the first full tbench
matrix (`benchmarks/results/2026-07-23_655be7b_dirty-2.json`, label
`first-full-matrix`). Method: per-benchmark autopsy of the runtime-specialized LLVM
clones (extracted via `--debug`), per-invocation op counting, and ns/call arithmetic
against Clojure, Racket 7.8, SBCL 2.6.6, and Chez 10.4.1 on the same workloads.

## 1. The scoreboard

Geomean of min-time ratios (tantalisp_time / rival_time; <1.0 = tantalisp faster):

| vs. | ratio | |
|---|---|---|
| Clojure (warmed) | **1.43×** | closest race, and the semantic peer |
| Racket 7.8 | 2.52× | pre-Chez-backend Racket, ms-resolution timer |
| SBCL | 2.52× | the native-compiler ceiling |
| Chez | 3.55× | fastest rival overall |

Headline positive: **tantalisp wins fib against all four** (4.43 ms vs 6.4–10.8 ms).

But geomeans hide the structure. Normalizing to **ns per function invocation**
(call counts from exact mirrors of each recursion) makes the story sharp:

| bench | invocations | tantalisp ns/call | best rival ns/call | gap |
|---|---|---|---|---|
| fib | 2,692,537 | **1.65** | 2.64 (sbcl) | we win |
| triang | 101 | ~7 | (sub-resolution) | no signal |
| sum | 500,002 | 4.71 | 0.81 (clojure `recur`) | 5.8× |
| div2 | ~500,000 | ~6 | 0.61 (clojure `recur`) | ~10× |
| takl | 536,668 | 12.7 | 1.50 (chez) | 8.5× |
| tak | 63,609 | **42.3** | 2.72 (sbcl) | 15.5× |

fib and tak are structurally the same program — a scalar-int recursion tree — yet
tantalisp spends 1.65 ns/call on one and 42.3 ns/call on the other. That 25×
spread within our own compiler is the finding. It means the slow benchmarks are
not "the compiler is slow"; they are three *specific, separable* taxes, each with
LLVM-level evidence.

## 2. The three taxes

### Tax 1: boxed return values on self-referential recursion (tak, 15.5× vs SBCL)

The specialized tak clone is
`define ptr @lambda_19_20(ptr, i64, i64, i64)` — parameters native, **return
boxed**. Consequences, verbatim in the IR: the leaf case calls `alloc_lisp_val`
just to box `z` (a heap allocation per leaf!); every recursive result is
tag-checked and unboxed before reuse; each consumed result is decref'd. Per call:
1 amortized malloc + 3 tag-checks + 3 unboxes + 3 decrefs — on a function whose
entire real work is one compare and three subtractions.

Why fib escapes: fib's return is `phi(1, add(...))` — both inputs statically Int,
so the clone returns native `i64`. tak's return is `phi(recursive-call-result, z)`
— and the recursive call's result type isn't known while the function's own return
type is being inferred, so it lands `Any` → boxed, and the self-composed call
`(tak (tak …) (tak …) (tak …))` re-imports that boxedness as tag-checked unboxes.
A classic fixed-point gap: the information exists, inference just doesn't iterate
on it.

**Opportunity: optimistic recursive-return inference.** When inferring a clone's
return type, seed the self-call's result type with the candidate return type
(bottom-up: the non-recursive paths' meet — here `Int` from `z@i64`), then verify
the fixed point holds. This is `constraint_solver`/`solve_function` territory and
mirrors machinery that already exists for parameter refinement. Expected effect:
tak's clone becomes all-i64 like fib's → ~1.7 ns/call → **~25× on tak**, beating
SBCL. It also removes a malloc-per-leaf-call, which matters everywhere this
pattern appears (any recursive function whose base case returns a scalar param).

### Tax 2: no TCO (div2, sum — 6–10× vs Clojure)

div2's and sum's clones are *perfect* — all-i64, direct self-call, zero boxing,
zero refcounting — except the tail call is a real `call`, so 500K frames get
pushed where every rival loops (Clojure `recur` by idiom; Racket/Chez/SBCL by
proper tail calls). ~6 ns vs ~0.6–2 ns per iteration; plus the long-standing
stack-overflow bug at deeper recursion (CLAUDE.md, DIV2).

**Opportunity, cheap first step: let LLVM do it.** We currently run **no IR-level
optimization passes** — only `OptimizationLevel::Aggressive` on the execution
engine, and calls aren't marked `tail`. The pattern in these clones (direct
recursive tail call, scalar i64 args, no allocas escaping) is precisely what
LLVM's `tailcallelim` rewrites into a loop. Experiment: run a minimal pass
pipeline (or at least `tailcallelim`) over the module before JIT, and/or
`set_tail_call(true)` on direct self-calls emitted in tail position. If it works,
div2/sum drop to loop speed *and* the stack-overflow bug class shrinks — for a
few dozen lines. Real TCO in our IR (or `loop`/`recur` surface forms) remains the
principled fix for mutual/indirect recursion, but should be sequenced after this
experiment tells us how much LLVM gives us for free.

### Tax 3: boxed-ABI functions never get specialized at all (takl, 8.5× vs Chez)

`mas`/`shorterp` (list-typed params) never receive an LLVM clone — confirmed by
exhaustive search of the dump: no `define` for them exists. Because `List`'s
canonical rep is already a boxed pointer, specialization concludes the ABI
wouldn't change and skips cloning — so all 536K calls route through
`runtime_get_var` + `runtime_specialize_and_call` (indirect dispatch, ×4
`runtime_get_var` per call site, decref/incref traffic at every boundary).
The tax here isn't boxing — lists are legitimately boxed — it's **dispatch**:
never getting direct `call @lambda_…` edges.

**Opportunity: monomorphic clones for unchanged ABIs.** Specialize (or at least
compile-and-bind direct calls for) functions whose argument *types* are known even
when their *reps* are already canonical-boxed. The value of a clone isn't only
unboxing — it's the direct call graph. Expected effect: takl's per-call cost drops
from 12.7 ns toward the few-ns range of a direct call + list ops. This dovetails
with typed-collections (M4): once `List(Int)` exists, these clones also unlock
element-level optimizations.

## 3. What we learned about the compiler (the good news)

- **The specialization pipeline's ideal case is genuinely world-class.** fib at
  1.65 ns/call beats SBCL (2.64), Chez (3.26), warmed Clojure (2.38). When a
  function goes fully native — i64 in, i64 out, direct calls — there is no
  competitiveness problem at all. The strategy (Julia-style specialization) is
  validated; the work remaining is *coverage*, not *quality*.
- **The taxes are separable and evidence-backed**, not diffuse "make everything
  faster" debt. Each has a named mechanism, a reproducing benchmark, and a
  predicted payoff the harness can verify.
- **Warmup curves already carry diagnostic signal**: takl's 3.6× first-iteration
  ratio is runtime re-specialization firing, visible per-run in the saved JSON.

## 4. Proposed priorities

Ranked by expected-payoff ÷ effort, each verifiable by a saved tbench run:

1. ~~**LLVM pass pipeline experiment**~~ — **DONE same day (2026-07-23), results
   beyond target.** `function(simplifycfg,tailcallelim)` on the module clone in
   `create_execution_engine_for_repl`: div2 22× (2.99ms→135.5µs), sum 21×
   (2.35ms→113.9µs), fib 1.65× (4.43→2.68ms), triang 9× (710→79ns); tak/takl
   unchanged (their taxes are elsewhere, as predicted). 50M-deep `div2-iter` no
   longer overflows — the DIV2 HIGH bug is fixed for direct self-recursion.
   New full-matrix geomeans (`llvm-pass-full-matrix`): **0.34× vs Clojure,
   0.61× vs SBCL, 0.81× vs Racket, 0.97× vs Chez** — faster than everything
   except a tie with Chez. Caveats: triang is now degenerate (79ns ≈ sub-µs;
   LLVM may be folding the accumulator recursion toward closed form — it now
   skews geomeans in *our* favor exactly as rivals' 0ns readings did in theirs;
   batching, §4.4, is now urgent for honesty). Mutual/indirect tail calls still
   unhandled — needs the tantalisp-IR tail-position pass emitting `tail`
   markers (next round) or real IR TCO.
1b. **Pass-pipeline follow-up (measured 2026-07-23, runs `passes-baseline` /
   `passes-curated`):** adding the other safe O1 constituents
   (mem2reg, sroa, early-cse, gvn, adce) to the pipeline improved **nothing** —
   our specialized clones are already too clean for them to bite. `instcombine`
   (and therefore `default<O1>`/`O2`) SEGFAULTS: it exploits UB in our emitted
   IR — bisected, filed as bug #13 (repro: suite under
   `TANTALISP_LLVM_PASSES="function(instcombine)"` dies at the checked-unbox
   tag-trap test; suspect the trap path's post-handler `unreachable`, or
   inbounds-GEP-on-null). Conclusion: keep `simplifycfg,tailcallelim` as the
   default; fix bug #13 before revisiting bigger pipelines — instcombine is
   also the pass that would clean tak's redundant tag-check chains, so it
   compounds with priority 2 below. `TANTALISP_LLVM_PASSES` env var stays as
   the experimentation hook.

2. **Recursive-return fixed-point inference** (Tax 1, ~a week): seed self-call
   result types from non-recursive paths in `solve_function`; verify. Target:
   tak ~25× improvement, beating SBCL; removes malloc-per-leaf on this pattern.
3. **Direct calls for boxed-ABI functions** (Tax 3, entangled with M4 planning):
   clone/bind direct call edges even when reps don't change. Target: takl
   toward ~3–4 ns/call, within 2–3× of Chez.
4. **Harness follow-ups** (small): batch-timing mode for sub-µs benchmarks
   (triang currently below rival clock resolution — proposal §6.3 of
   benchmark-harness.md); `brew upgrade racket` for a fair modern Racket;
   microbenchmarks `sumf`/`mapfilter`/`respec` targeting the numeric tower and
   HOF dispatch, where none of the Gabriel set looks.

fib stays untouched as the regression sentinel: any of the above that moves fib
*up* is doing something wrong.

## 5. Evidence trail

- Full dossier (all specialized LLVM bodies, op counts, call-count derivations):
  `docs/bench-dossier-2026-07-23.md`. Reproduce any of it:
  `echo '<defs> (<call small-params>)' | ./target/release/tantalisp --debug`,
  then grep `define` for the clones.
- Canonical numbers: `benchmarks/results/2026-07-23_655be7b_dirty-2.json`;
  regenerate charts with `cargo run -p tbench --release -- report --html`.
- Caveats: Racket 7.8 predates the Chez backend and times in wall-clock ms
  (its triang floors to 0 and is excluded from geomeans); Chez's triang is also
  sub-resolution; takl's recursive-call dispatch shape is inferred from the
  observed top-level call site (its functions have no compiled body to read).

---

# Iteration 2 (2026-07-23, later the same day) — TCO landed; bug #13 root-caused; instcombine unlocked

Iteration 1's priority 1 (LLVM pass pipeline) was executed the same day and
overshot its target; the follow-up experiment ("which other passes help?")
produced a crash, a root cause, a two-line fix, and a harness lesson. In order:

## 1. The TCO win (priority 1, closed)

`function(simplifycfg,tailcallelim)` on the module clone in
`create_execution_engine_for_repl` (the single choke point all three JIT paths
share). We had been running **zero** IR-level passes — the engine's
`OptimizationLevel::Aggressive` is backend-only — and `simplifycfg` was
required before `tailcallelim` because our if-emission's phi-merge blocks keep
calls out of literal tail position.

Results (`tbench compare first-full-matrix llvm-pass-pipeline`): div2 **22×**
(2.99 ms → 135.5 µs), sum **21×**, fib 1.65×, triang 9×; tak/takl unchanged —
exactly as Iteration 1 predicted, since their taxes are elsewhere. 50M-deep
`div2-iter` no longer overflows: the DIV2/no-TCO HIGH bug is **fixed for
direct self-recursion** (mutual/indirect tail calls still pending a
tantalisp-IR tail-position pass emitting `tail` markers).

New full-matrix geomeans (run `llvm-pass-full-matrix`): **0.34× vs Clojure,
0.61× vs SBCL, 0.81× vs Racket, 0.97× vs Chez** (<1.0 = tantalisp faster) —
from slower-than-everything to faster than all but a tie with Chez, in ~40
lines. Caveat: triang is now degenerate (~79 ns; LLVM folds the accumulator
recursion), skewing geomeans in our favor the same way rivals' 0 ns readings
did in theirs — the batched-timing follow-up is now urgent for honesty.

## 2. "What other passes?" → the instcombine crash → bug #13 root cause

Sweeping the O1 constituents individually (via the new `TANTALISP_LLVM_PASSES`
env override): mem2reg, sroa, early-cse, gvn, inline, globalopt, deadargelim,
ipsccp all safe; **any pipeline containing `instcombine` segfaulted**, which
also blocked `default<O1>`/`O2`. A curated all-safe pipeline
(mem2reg,sroa,early-cse,simplifycfg,tailcallelim,gvn,adce) measured **no
improvement** — the specialized clones are already minimal SSA with nothing
for redundancy elimination to find.

Root cause of the crash (initially filed as "UB in our emitted IR" — that
hypothesis was **wrong**): `ctx.create_module()` produces a module with **no
target datalayout**. The execution engine used to stamp it implicitly, but
only at engine creation — *after* the point where the pass pipeline now runs.
instcombine canonicalizes struct-field GEPs to raw byte offsets using the
module's datalayout, so it computed `LispValLayout.data` (the i64) at **offset
4** under default layout rules, while the Rust `#[repr(C)]` structs and every
other access use the ABI-correct **offset 8**. Every boxed value's data was
then read 4 bytes into the padding → garbage pointers → SIGSEGV. The passes
that "worked" before were merely the ones that never compute type layouts.
Verified externally: `opt -passes=instcombine` on the dumped module flips the
offset from 4 to 8 the moment a correct `target datalayout` line is present.

**Fix (two lines + comment in `CodeGen::new`):** stamp `module.set_triple()` +
`module.set_data_layout()` from the TargetMachine at module creation. With it,
instcombine, `default<O1>`, and `default<O2>` all pass the full 572-test suite.

## 3. Post-fix pass measurements → new default pipeline

| pipeline | div2 | fib | tak | takl | startup |
|---|---|---|---|---|---|
| simplifycfg,tailcallelim | 135.5 µs | 2.88 ms | 3.15 ms | 8.83 ms | ~0.43 s |
| + instcombine | 139.3 µs | **2.26 ms** | 3.14 ms | **6.22 ms** | ~0.43 s |
| default\<O1\> | 135.5 µs | 3.13 ms | 3.85 ms | 7.23 ms | ~0.56 s |
| default\<O2\> | *57 ns* | *55 ns* | 2.73 ms | 6.00 ms | ~0.48 s |

**New default: `function(simplifycfg,instcombine,tailcallelim)`** — fib and
takl gains, everything green, no startup cost. Full O1/O2 buy nothing further
that we can trust (see below) and O1 costs ~0.1 s startup.

## 4. Lesson: O2 defeats the driver protocol (harness follow-up)

`default<O2>`'s div2/fib "times" (~55 ns) are fake: post-specialization these
are provably pure i64 functions, so LICM hoists the loop-invariant `(main)`
call out of the driver's timing loop — each iteration times two `nano-time`
calls and nothing else. The benchmark *results* stay correct; the *timings*
measure an empty loop. Standard fix (queued as a harness follow-up alongside
batched timing): the driver must opaquely consume each iteration's result
inside the timed region (result-sink), so the workload can't be hoisted or
dead-coded. Until then, O2-class pipelines must not be benchmarked with this
driver.

## 5. Where this leaves the priorities

1. ~~LLVM pass pipeline~~ — done, beyond target (§1); default now includes
   instcombine (§3).
2. **Recursive-return fixed-point inference (tak)** — now clearly the top
   open item, and the pass experiment *strengthened* the case: even
   `default<O2>` barely moves tak (2.73 ms), because no LLVM pass can delete
   the `alloc_lisp_val`-per-leaf-call that the boxed return forces. This is
   inference work or nothing.
3. Direct calls for boxed-ABI functions (takl) — unchanged from Iteration 1;
   instcombine trimmed takl to ~6.2 ms but the 4× gap to Chez remains
   dispatch-shaped.
4. Harness follow-ups, now three: batched timing for sub-µs benchmarks
   (triang), **result-sink in the driver protocol** (§4), modern Racket.

Evidence for this iteration: saved runs `passes-baseline` / `passes-curated`
(pre-fix), suite runs under `TANTALISP_LLVM_PASSES` configs (post-fix), and
the offset-4/offset-8 `opt` diff. Uncommitted at time of writing pending
review: the datalayout fix + new default pipeline (`src/codegen/codegen.rs`).

## 6. Addendum: v1.1 microbenchmarks built (sumf, mapfilter, respec)

Suite is now 9 benchmarks. First readings and what they immediately taught:

- **sumf** (`(reduce + 0.0 (range 8000))`): 3.00 ms min, **warmup 9.9×** — the
  float-reduce path pays a visible first-call specialization cascade.
- **mapfilter** (`(sum (map inc1 (filter big (range 5000))))`): 4.13 ms min,
  **warmup 30×(!)** — the HOF pipeline's first call is a specialization storm;
  by far the largest warmup ratio in the suite and a direct probe of Tax 3
  territory. Side-finding: `(map + lst)` doesn't error — unary `+` acts as
  identity — a soft variant of the builtins-not-first-class bug (#5).
- **respec** (indirect `gen-loop` driven with Int then Float accumulators):
  steady ~4.5 µs, warmup 1.13×. Two findings: (a) **runtime re-specialization
  itself is cheap** — hundreds of ns one-time, only visible at small N; the
  interesting curves in this suite are the *cascades* (sumf/mapfilter), not
  single re-specializations. (b) **New bug (#14, MEDIUM-HIGH)**: summing the
  two results — `(+ int-result float-result)` — panics codegen ("Found
  FloatValue but expected IntValue", `get_int_operand`) when the Float arrives
  from an indirect/re-specialized call; both callee shapes reproduce it.
  Repro preserved verbatim in `respec.tlsp`'s header; benchmark works around
  it by returning `(list i f)`.

Microbenchmark thesis validated on day one: respec was *designed* to walk the
numeric-tower × specialization seam and found a hard panic there within the
hour.

---

# Iteration 3 (2026-07-24) — type predicates; DERIV/BROWSE/BOYER land; the suite gets honest

## 1. Type predicates (mechanical prerequisite, done)

13 predicates (`symbol? keyword? string? list? nil? number? int? float? bool?
fn? map? vector? set?`) as PrimOps via the nano-time recipe: tag-load+compare
for boxed values, **constant-folded for natively-repped values** (an unboxed
i64 makes `(number? x)` compile to `true` — free), evaluator builtins for
backend parity. Suite 576 green. This dissolved the stale "symbols/assoc need
maturing" blocker — audited empirically first: symbol equality, quoted-expr
destructuring, structural `=`, and symbol-keyed maps all already worked; the
predicates were the only real gap (with `(seq e)`-returns-nil-on-atoms as the
day-zero workaround that proved DERIV writable before they existed).

## 2. Three "bigger" Gabriel benchmarks (suite: 9 → 12)

- **deriv** — faithful port (+/-/*/÷ incl. quotient rule); 100 differentiations
  of the classic polynomial, leaf-count-summed (anti-LICM, expected `2300`).
  Rivals ported for all four languages.
- **browse** — 40-unit database, `(? name)` marker-list pattern variables,
  full unify-with-bindings matcher, deterministic in-language LCG (expected
  exactly `100`). Tantalisp-only so far.
- **boyer** — reduced-but-structurally-faithful: `one-way-unify`/`rewrite`/
  `rewrite-args` verbatim, 18 rules (vs ~100), 3-variable tautology via case
  split. Tantalisp-only so far.

## 3. First bigger-program standings — the suite got harder, honestly

deriv, all five implementations (result `2300` everywhere):

| impl | min | warmup× |
|---|---|---|
| chez | 77 µs | 1.14× |
| racket | 79 µs | 3.2× |
| sbcl | 82 µs | 1.07× |
| clojure | 1.84 ms | 2.8× |
| tantalisp | 3.27 ms | **207×** |

Tantalisp is **~40× behind the native Lisps** on symbolic code — and deriv's
**207× warmup ratio** is the biggest specialization cascade ever observed in
the suite. Both findings are Tax 3 at scale (boxed-ABI list functions never
specialized, everything through indirect dispatch + refcount traffic), plus
allocation churn from expression building. Exactly the YJIT lesson operating
as designed: microbenchmarks flattered us; the first bigger program moved the
12-benchmark geomeans from 0.34/0.61/0.81/0.97 (Iteration 2) to **0.39 vs
Clojure / 1.02 vs SBCL / 1.43 vs Racket / 1.73 vs Chez** (run
`gabriel-big-first-matrix`). Still ~2.5× faster than Clojure overall; now dead
even with SBCL; behind the Schemes. Priority 3 (direct calls for boxed-ABI
functions) just got a much bigger constituency — deriv/browse/boyer all sit
on it.

## 4. Bugs found by the ports (the benchmarks keep earning their keep)

- **#15 (MEDIUM)**: anonymous `fn` literal in an `if` THEN branch crashes IR
  building — `(if true (fn [t] (+ t 1)) 99)` → "IRBuilder current_block not
  found!"; else-branch fine; dead then-branch still crashes. Workaround
  (hoist to named helpers) applied throughout boyer.tlsp.
- **Truthiness trap** (not a bug, a doc item): `0` is truthy — a C-style
  `0`-as-false return in browse's matcher silently broke matching. Ports from
  other Lisps need auditing for this.

## 5. Iteration 3 addendum: all rivals ported — the full honest matrix

sumf/mapfilter/browse/boyer ported to all four rivals (respec stays
tantalisp-only by design — it measures our re-specialization machinery).
All 20 new cells verify against the exact expected strings. Full-matrix
geomeans (run `full-matrix-all-rivals`, 11 shared benchmarks):

| vs. | Iter 2 (6 micro) | Iter 3 (11 incl. symbolic) |
|---|---|---|
| Clojure | 0.34× | **0.90×** (≈ tied) |
| SBCL | 0.61× | **3.46×** |
| Racket | 0.81× | **3.82×** |
| Chez | 0.97× | **5.52×** |

The bigger-program suite flipped the standings: we're ~tied with Clojure
overall and 3.5–5.5× behind the native Lisps, dominated by the symbolic
benchmarks (boyer: tantalisp 2.7ms vs sbcl/chez ~55µs = ~50×; browse 5.1ms
vs 137µs; deriv 40×). All of it is Tax 3 terrain — list-typed functions
never specialized, indirect dispatch + refcount churn per call — now with
four benchmarks' weight behind it. boyer's warmup ratio: **1776×**.

Port notes: sumf's float result exposed per-language printer divergence
(Clojure `Double.toString` and SBCL both default to scientific notation ≥1e7);
handled inside the two benchmark files (a `print-method` extension / a
narrowly-scoped `FORMAT` wrapper), documented in their headers. Blast radius
is one process per run (each benchmark runs standalone), but if a cleaner
driver-level convention is ever wanted, that's where it belongs.

---

# Iteration 4 (2026-07-24) — symbolic autopsy: Tax 3 re-attributed, a new Tax 4 named

Method as Iteration 1 (clone inventory from --debug dumps, Python call-count
mirrors, ns/call vs `full-matrix-all-rivals`). Full evidence:
`docs/symbolic-dossier-2026-07-24.md`. Headline decomposition:

| bench | calls (hot fn) | tantalisp ns/call | best rival | gap | warmup clones |
|---|---|---|---|---|---|
| deriv | 1,100 (deriv) | 3,021 | 71.8 (chez) | 42× | 4 |
| boyer | 2,505 (one-way-unify) | 1,129 | 22.0 (sbcl) | 51× | **39** |
| browse | 10,144 (match) | 484 | 13.1 (sbcl) | 37× | 11 |

## 1. Iteration 3's attribution was WRONG in an important way

The symbolic gap was blamed on Tax 3 ("list-typed functions never get clones",
extrapolated from takl's mas/shorterp). The dumps refute the extrapolation:
**deriv, match, and one-way-unify all DO receive specialized LLVM clones.**
The dominant cost is inside the clones:

- **Tax 4 (new): quoted-symbol literals are allocated per evaluation, and
  symbol `=` is a string compare.** Every `(= (car e) '+)` dispatch node
  allocates a fresh boxed string + memcpy for the literal, then calls
  `runtime_equals` on string bytes. deriv's clone: 56 `alloc_lisp_val` +
  26 `alloc_cons_cell` + 72 incref/33 decref + **15 runtime_equals** per call
  — on a function whose real work is a few list destructures. All three
  benchmarks pay this at every dispatch node; it is the common thread.
- **Fix:** intern symbols — the compiler already has `SymbolId`s at parse
  time. Quoted symbol literals become process-wide singletons (materialized
  once, not per evaluation), and `=` on two symbols becomes an id/pointer
  compare with no allocation. Mechanical-ish; predicted to remove the
  majority of deriv/browse/boyer's per-call cost and to compound with every
  future symbolic program (BROWSE/BOYER at full scale, macros, a self-hosted
  reader…).
- Tax 3 (dispatch-only functions) remains real but narrower than believed —
  takl's shape still reproduces it; it is no longer the symbolic suite's
  primary tax.

## 2. Clone-cascade economics (warmup ratios explained)

boyer's 1,693× warmup = **39 distinct clones on one call** — `one-way-unify`
alone spawns 12 (one per `List|Bool|Any` arg-tuple across 3 params): a real
combinatorial fan-out. browse's structurally-identical `match` clones exactly
**once** (all call sites hit `(List,List,List)`) → warmup only 23×. Clone
count is workload-shape-dependent, not code-size-dependent. Watch item: a
max-specializations/widening policy (Julia's `max_methods` analog) before
user programs hit pathological tuple fan-outs.

## 3. Bug #16 root-caused (dossier §backtrace)

The HOF-lambda abort is an **LLVM PHI type mismatch inside the
runtime-specialized `map`-callback clone** (i64 vs differently-typed incoming
edge) → module verification fails → inkwell panics at `Module::clone` in
`runtime_specialize_inner` → non-unwinding abort at the extern-C boundary.
Same seam as #14 (type-inconsistent IR out of runtime specialization of
lambdas with control flow). The two bugs are one work item: make
runtime-specialized clones type-consistent (normalize_call_args/phi-rep
handling on the runtime path), plus a verifier-before-clone guard that turns
future occurrences into graceful errors instead of aborts.

## 4. Priorities, re-ranked (v4)

1. **Symbol interning + quoted-literal constant pooling (Tax 4)** — new №1:
   biggest measured constituency (three benchmarks × every dispatch node),
   clear mechanical path, compiler already has the ids.
2. **Runtime-specialization type-consistency (#14 + #16)** — correctness
   (a panic and an abort) on the same seam; add module-verify guard.
3. **tak recursive-return inference (Tax 1)** — unchanged, still the
   biggest single-benchmark multiplier (~25×).
4. **Tax 3 direct calls** (takl's shape) — demoted: real, but no longer
   carries the symbolic suite.
5. Harness: driver result-sink (pre-req for trusting O2-class pipelines),
   batched timing (triang), report nav/reorder.
