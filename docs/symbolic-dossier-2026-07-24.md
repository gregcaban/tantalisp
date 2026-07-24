# Tantalisp Benchmark Evidence Dossier — SYMBOLIC Suite (deriv, browse, boyer)

Generated 2026-07-24, branch `feat/benchmark-harness`, binary `./target/release/tantalisp`
(release) / `./target/debug/tantalisp` (debug, bug #16 probe only). Results reference
`benchmarks/results/2026-07-24_dc2048f_dirty-2.json`, label `full-matrix-all-rivals`.

Method, matching `docs/bench-dossier-2026-07-23.md`:

```
<benchmark source, comments stripped (lexer has no `;` support — same strip the
tbench harness applies, tools/tbench/src/runner.rs:strip_line_comments)>
+ small loop-count substitution + trailing `(main)`
| ./target/release/tantalisp --debug --file <tmp> < /dev/null > dump.txt 2>&1
```

`--debug` dumps the **full accumulated module IR after every top-level form** (confirmed
empirically — each `AST:` marker corresponds 1:1 to one top-level form, and the printed
`define`/`declare` block is the whole current module, so later blocks are strict supersets
of earlier ones and multiplicities of a given clone are re-print noise, not extra compiles).
A second variant per benchmark appends one dummy `(def _flush 1)` after `(main)` to force one
more full-module redump, since the process otherwise exits immediately after the (main)
form's own compile block, cutting off the LLVM text for clones the runtime JITs *during*
that (main) call (their `Registering:` metadata prints, but the LLVM IR text doesn't, until
the next top-level form triggers a redump).

Small-param variants used for IR extraction: `deriv-loop 100→3`, `boyer-loop 3→1`,
`browse-loop 4→1`. Canonical params (deriv-loop 100, boyer-loop 3, browse-loop 4) used only
for call-count arithmetic (§ per-benchmark, verified against each benchmark's own `expected`
field in the results JSON — all three matched exactly, so the Python mirrors below are
faithful translations, not approximations of benchmark semantics).

Source defs: `benchmarks/suite/{deriv,boyer,browse}/{deriv,boyer,browse}.tlsp` (each carries
its own long doc-comment header explaining representation choices; not reproduced here).

---

## 1. DERIV

### 1.1 Clone inventory (small-param dump, `deriv-loop 3`)

Warmup cascade (comparing the full-module dump right after `(def main ...)` vs. the final
dump after `(main)` executes — i.e. everything newly `define`d is a clone the runtime JIT
compiled *during that one call*):

| new clone | source fn | signature |
|---|---|---|
| `lambda_22_23` | `main` | `() -> Any` |
| `lambda_21_24` | `deriv-loop` | `(Any, Any) -> Any` (int-annotated params never resolved past Any — see 1.4) |
| `lambda_19_25` | `deriv` | `(Any) -> Any` |
| `lambda_1_26` | `core/map` | `(Any, Any) -> Any` |

**4 specializations fire on the single warmup call** — every user function that's actually
on deriv's call path (`main`, `deriv-loop`, `deriv`, `map`) gets a compiled-on-first-call
native clone. Unlike boyer (§2), there is **no combinatorial explosion**: `deriv` is called
with exactly one shape of argument (`List` or a bare `Symbol`/`Int` leaf — but the function's
own param stays typed `Any` throughout, i.e. **one clone total**, not one per leaf-vs-list
call). This matches deriv's tree shape: every recursive call passes a full sub-`(op arg
arg...)` node or an atom, and both collapse to the same `Any`-typed clone because the
compiler never narrows `e`'s type below `Any` (it's used both as a list and possibly a bare
symbol in the same function body, so `Any` is the tightest static type it can carry into a
`define`).

### 1.2 Hot-fn LLVM excerpt: `deriv`'s clone (`lambda_19_25`, `(Any) -> Any`)

714 total lines (all branches of the `+`/`-`/`*`/`/`/atom dispatch, only one taken per
dynamic call). Per-function static op counts (sum over the whole body, not one dynamic
path):

| op | count |
|---|---|
| `alloc_lisp_val` | 56 |
| `alloc_string` | 16 |
| `alloc_cons_cell` | 26 |
| `memcpy` | 16 |
| `lisp_val_incref` | 72 |
| `lisp_val_decref` | 33 |
| `runtime_equals` | 15 |
| `runtime_poly_first` | 14 |
| `runtime_poly_*` (total) | 32 |
| direct self-recursive calls (`call ptr @lambda_19_25`) | 4 |
| calls into `map` (`call ptr @lambda_1_26`) | 2 |

Key excerpt — the `(= (car e) '+)` check, i.e. **every symbol-tag test allocates a fresh
boxed string and heap-copies the literal before comparing**, on every single AST-node visit:

```llvm
bb1:                                              ; preds = %bb0
  call void @lisp_val_incref(ptr %1)
  %first = call ptr @runtime_poly_first(ptr %1)
  %call_alloc_fn11 = call ptr @alloc_lisp_val()
  %tag_ptr12 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn11, i32 0, i32 0
  store i8 9, ptr %tag_ptr12, align 1
  %call_alloc_fn13 = call ptr @alloc_string(i64 2)
  %memcpy_call14 = call ptr @memcpy(ptr %call_alloc_fn13, ptr @str_literal.263, i64 2)
  %data_ptr15 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn11, i32 0, i32 1
  %ptr_to_int16 = ptrtoint ptr %call_alloc_fn13 to i64
  store i64 %ptr_to_int16, ptr %data_ptr15, align 8
  call void @lisp_val_incref(ptr %first)
  call void @lisp_val_incref(ptr %call_alloc_fn11)
  %runtime_equals17 = call ptr @runtime_equals(ptr %first, ptr %call_alloc_fn11)
  %tag_ptr18 = getelementptr inbounds nuw %LispValLayout, ptr %runtime_equals17, i32 0, i32 0
  %load_tag19 = load i8, ptr %tag_ptr18, align 1
  %is_correct_tag20 = icmp eq i8 %load_tag19, 1
  br i1 %is_correct_tag20, label %tag_ok21, label %tag_trap22
```

This pattern (alloc a `LispVal`, alloc + memcpy a 1-2 byte string literal, incref both sides,
call `runtime_equals`, then re-check the *result's* tag before trusting it as Bool) repeats
for **every** `(= (car e) 'sym)` dispatch node — 4 times in the worst case (`+`/`-`/`*`/`/`
chain) before falling through to the `(if (= e 'x) ...)` leaf check, which repeats the same
pattern a 5th time. Symbol comparison here costs an allocation, not a tag/interned-id
compare — the single biggest structural finding for this benchmark.

### 1.3 Call-count arithmetic (canonical `deriv-loop 100`)

Python mirror of the recursion (verified: `leaf-count` sum over 100 iterations = **2300**,
exactly matching the benchmark's own `expected` field in the results JSON):

| metric | per iteration | × 100 iterations |
|---|---|---|
| `deriv()` invocations | 11 | **1,100** |
| cons-cell allocations (fresh result tree) | 32 | **3,200** |
| result leaf-count | 23 | 2,300 (= benchmark output) |

(11 calls/iteration: 1 top `+` node with 4 children each spawning a `*`-or-leaf branch — 3
`*` nodes contributing 1+2=3 nested `deriv` calls each internally, 1 leaf-constant child
contributing 1 call, plus the outer call = 1+4+3×2 = 11.)

### 1.4 ns/call vs. best rival (min_ns, `full-matrix-all-rivals`)

| impl | min_ns (deriv) |
|---|---|
| tantalisp | 3,323,596 |
| clojure | 1,892,571 |
| racket | 93,994 |
| sbcl | 80,000 |
| chez | **79,000** |

Using `deriv()` call count (1,100) as the shared denominator:

| impl | ns/deriv-call |
|---|---|
| tantalisp | 3,021.5 |
| chez (best) | 71.8 |

**tantalisp is ~42× slower per `deriv()` call than chez** — consistent with §1.2's finding
that every symbol dispatch inside the hot function allocates.

### 1.5 Warmup cascade census

`warmup_ns[0]` (first call, cold) = 675,471,037 ns vs. steady-state min = 3,323,596 ns →
**203× warmup/steady ratio** (matches the ~207× figure in prior notes). Directly attributable
to the 4-clone cascade in §1.1: `main`, `deriv-loop`, `deriv`, `map` each get JIT-compiled
from scratch inside that one call (no combinatorial blowup here, unlike boyer — see §2.5).

### 1.6 Allocation profile

Every `deriv()` call on a `+`/`-` node does `(cons OP (map deriv (cdr e)))` — 1 outer `cons`
+ N element-conses from `map` building its result list (N = arity of the node). Every `*`/`/`
node does 2-3 explicit `(list ...)` calls of 3 elements each (9 cons cells for `*`, 15 for
`/` — the quotient rule nests three 3-element `list`s inside the outer 3-element `list`).
Per §1.3, canonical run: **3,200 fresh cons cells** across 100 iterations, on top of the
`LispVal` box for every `Int` leaf (`0`/`1`) and every symbol literal built for dispatch
comparisons (§1.2) — the true total node/box count is materially higher than the cons-cell
figure alone; GC_DEBUG wasn't run for an empirical total (optional per plan, skipped for
time).

---

## 2. BOYER

### 2.1 Clone inventory (small-param dump, `boyer-loop 1`)

FunctionId → source-name map (from `; <name>: (...) -> ... @fNN` debug comments):

```
f19=match-var?  f20=lookup  f21=one-way-unify-args  f22=one-way-unify
f23=instantiate-args  f24=instantiate  f27=rewrite-args  f28=try-rules
f29=rewrite  f30=find-var-list  f31=find-var  f32=term-subst-args
f33=term-subst  f34=tautp  f35=boyer-loop  f36=main
```

Warmup cascade (single `boyer-loop 1` call, i.e. one `(tautp theorem)` proof): **39 distinct
specialized clones** fire, one `Registering:` event per unique argument-type tuple:

| source fn | # distinct clones | arg-type tuples seen |
|---|---|---|
| `one-way-unify` (f22) | **12** | `(List,List,Any)`, `(Any,List,Any)`, `(Any,Bool,Any)`, `(List,List,List)`, `(List,Bool,List)`, `(Any,List,List)`, `(Bool,List,Any)`, `(Bool,List,List)`, `(Any,Bool,List)`, `(List,Bool,Any)`, `(Bool,Bool,Any)`, `(Bool,Bool,List)` |
| `rewrite` (f29) | 4 | `List`, `List`, `Any`, `Bool` |
| `find-var` (f31) | 3 | `List`, `Any`, `Bool` |
| `instantiate` (f24) | 3 | `Bool,List`, `List,List`, `Bool,Any` |
| `term-subst` (f33) | 2 | `List,Any,Bool`, `Any,Any,Bool` |
| `try-rules` (f28) | 2 | `List,List`, `List,List` (distinct sites) |
| `one-way-unify-args` (f21) | 2 | `List,List,Any`, `List,List,List` |
| `lookup` (f20) | 2 | `Any,Any`, `Any,List` |
| `match-var?` (f19) | 2 | `List`, `Bool` |
| `tautp` (f34), `boyer-loop` (f35), `main` (f36), `find-var-list` (f30), `term-subst-args` (f32), `rewrite-args` (f27), `instantiate-args` (f23) | 1 each | — |

**`one-way-unify` alone accounts for 12/39 (31%) of the warmup cascade** — its 3 parameters
(`term1`, `term2`, `bindings`) each independently vary across `List | Bool | Any` as the
matcher recurses through the rule tree and case-split substitutions, so the runtime
specializer JITs a fresh native function per *tuple*, not per parameter. This is a
combinatorial-explosion signature that deriv (§1, single clone per function) does not show —
directly explains why boyer's warmup ratio (§2.5) is ~8× worse than deriv's.

### 2.2 Hot-fn excerpts

**Mid-level IR for the generic `one-way-unify` (`function @f22`, before any specialization)**
— the structure every one of the 12 clones re-derives:

```
function @f22(%789: Any, %790: Any, %791: Any) -> Any {
bb0:
  %792: Any = const fail
  %793: Bool = Eq(%791, %792)
  branch %793, bb1, bb2
bb2:
  %795: (Any) -> Any = load_global #17 as (Any) -> Any   ; match-var?
  %796: Any = call %795(%790)
  branch %796, bb4, bb5
...
bb16:
  %814: Any = First(%789)
  %815: Any = First(%790)
  %816: Bool = Eq(%814, %815)
  branch %816, bb19, bb20
bb19:
  %817: (Any, Any, Any) -> Any = load_global #19 as (Any, Any, Any) -> Any  ; one-way-unify-args
  %818: Any = Rest(%789)
  %819: Any = Rest(%790)
  %820: Any = call %817(%818, %819, %791)
```

**LLVM for the most-hit concrete clone, `lambda_22_53` (`List,List,List`)** — 330 lines,
per-call static op counts:

| op | count |
|---|---|
| `alloc_lisp_val` | 15 |
| `alloc_string` | 6 |
| `alloc_cons_cell` | 3 |
| `memcpy` | 6 |
| `lisp_val_incref` | 25 |
| `lisp_val_decref` | 12 |
| `runtime_equals` | 12 |
| `runtime_poly_*` | 10 |
| `type_assert_error_handler` | 5 |
| indirect/direct calls back into itself or siblings | 1 (direct) |

Same `alloc_string`+`memcpy`+`runtime_equals` symbol-compare tax as deriv (§1.2), now paid
per unification step across a term tree, and stacked with 5 separate `type_assert_error_handler`
tag-check traps per call (one per boxed value whose tag must be re-verified before use).

### 2.3 Call-count arithmetic (canonical `boyer-loop 3`, 3 independent proofs of the same
3-free-variable tautology)

Faithful Python translation of `match-var?`/`lookup`/`one-way-unify(-args)`/`instantiate(-args)`/
`rewrite(-args)`/`try-rules`/`find-var(-list)`/`term-subst(-args)`/`tautp` (verified: total
result = **3**, exactly matching the benchmark's `expected` field):

| metric | per proof | × 3 proofs |
|---|---|---|
| `tautp()` invocations (incl. case-split recursion) | 5 | 15 |
| `rewrite()` invocations | 134 | **402** |
| `one-way-unify()` invocations | 835 | **2,505** |

### 2.4 ns/call vs. best rival

| impl | min_ns (boyer) |
|---|---|
| tantalisp | 2,827,829 |
| clojure | 2,993,210 |
| racket | 107,910 |
| sbcl | **55,000** |
| chez | 56,000 |

Using `one-way-unify` calls (2,505, the dominant hot path per §2.1's clone-count skew):

| impl | ns/unify-call |
|---|---|
| tantalisp | 1,128.7 |
| sbcl (best) | 22.0 |

**~51× slower per `one-way-unify` call than sbcl** — worse than deriv's 42× per-call ratio,
consistent with boyer paying both the symbol-compare tax (§2.2) *and* a much larger warmup
tax (§2.5) per call than deriv.

### 2.5 Warmup cascade census

`warmup_ns[0]` = 4,786,010,820 ns vs. steady-state min = 2,827,829 ns → **1,693× warmup/steady
ratio** (matches the ~1,776× figure in prior notes). Directly attributable to the 39-clone
cascade in §2.1 — roughly **8× more distinct native compiles fire on boyer's single warmup
call than on deriv's** (39 vs. 4), driven almost entirely by `one-way-unify`'s 12-way
argument-type-tuple explosion. This is the clearest evidence in the whole symbolic suite that
runtime specialization cost scales with the *cross product* of a function's parameter-type
diversity, not just its call count.

---

## 3. BROWSE

### 3.1 Clone inventory (small-param dump, `browse-loop 1`)

FunctionId map: `f19=match-var?  f20=lookup  f21=match-variable  f22=match  f23=next-state
f24=make-unit  f25=build-units  f26=?  f29=rewrite(n/a)  f30=match-pattern-all
f31=match-all-patterns  f32=browse-loop  f33=main`. (`build-units`/`make-unit`/`next-state`
run at **def-time**, not inside `main` — `(def units (build-units 40 42 '()))` is a top-level
call, so their clones (`lambda_24_27`, `lambda_23_28`, `lambda_25_26` — all `Int`-typed,
fully unboxed) are compiled and printed **before** `main` ever runs; they are cheap,
non-recurring one-time setup cost, not part of the per-call hot path.)

Warmup cascade (single `browse-loop 1` call, i.e. one full `match-all-patterns` pass over 6
patterns × 40 units): **11 distinct specialized clones** fire:

| new clone | source fn | signature |
|---|---|---|
| `lambda_32_35` | `browse-loop` | `(Int, Int) -> Any` |
| `lambda_33_34` | `main` | `() -> Any` |
| `lambda_31_37`, `lambda_31_36` | `match-all-patterns` | 2 distinct `(List, List)` call-site tuples |
| `lambda_30_38`, `lambda_30_39` | `match-pattern-all` | 2 distinct `(List, List)` tuples |
| `lambda_21_43` | `lookup`(?)/`match-variable` | `(List, List, List)` |
| `lambda_19_42` | `match-var?` | `(List)` |
| `lambda_20_44` | `lookup` | `(List, List)` |
| `lambda_22_41` | **`match`** | `(List, List, List)` — **only ONE clone total** |
| `lambda_29_40` | (helper) | `(List, List)` |

Contrast with boyer's `one-way-unify` (§2.1, 12 clones): browse's structurally-equivalent
`match` (same one-way walk, minus the one-way asymmetry) fires **exactly once** — every call
site in this benchmark's fixed 6-pattern × 40-unit workload happens to hit `match` with the
same `(List, List, List)` shape, so there's no type-tuple fan-out here. This is the
mechanistic explanation for why browse's warmup ratio (§3.5) is far milder than boyer's
despite both being pattern-matching engines over similar-shaped code.

### 3.2 Hot-fn excerpts

**Mid-level IR, generic `match` (`function @f22`)**:

```
function @f22(%784: Any, %785: Any, %786: Any) -> Any {
bb0:
  %787: Any = const fail
  %788: Bool = Eq(%786, %787)
  branch %788, bb1, bb2
...
bb16:
  %800: Any = load_global #20 as Any        ; redundant: same global loaded twice below
  %801: Any = Rest(%784)
  %802: Any = Rest(%785)
  %803: Any = load_global #20 as Any        ; <- duplicate load_global, same symbol
  %804: Any = First(%784)
  %805: Any = First(%785)
  %806: Any = call %803(%804, %805, %786)
  %807: Any = call %800(%801, %802, %806)
```

Note the **duplicate `load_global #20`** (loading `match`'s own function pointer twice for
the two nested self-calls instead of caching it once) — a small, mechanically fixable
inefficiency independent of the boxing/allocation story, visible in the mid-level IR before
LLVM lowering.

**LLVM for the one concrete `match` clone, `lambda_22_41` (`List,List,List`)** — 184 lines:

| op | count |
|---|---|
| `alloc_lisp_val` | 7 |
| `alloc_string` | 5 |
| `alloc_cons_cell` | 0 |
| `memcpy` | 5 |
| `lisp_val_incref` | 10 |
| `lisp_val_decref` | 6 |
| `runtime_equals` | 6 |
| `runtime_poly_*` | 4 |
| `type_assert_error_handler` | 2 |
| calls into itself/siblings (`lambda_22_41`, `lambda_21_43`) | 3 |

Roughly half the allocation weight of boyer's `one-way-unify` clone (§2.2) per call — no
`cons`/`alloc_cons_cell` at all (this clone's dynamic path never builds new bindings-list
cells; `match-variable`, called out via `lambda_21_43`, does that separately).

### 3.3 Call-count arithmetic (canonical `browse-loop 4`, 4 passes × 6 patterns × 40 units)

Python mirror of `match`/`match-variable`/`lookup`/`match-count`/`match-pattern-all`/
`match-all-patterns` plus the unit-database LCG (`next-state`/`make-unit`/`build-units`)
(verified: total match-success count = **100**, exactly matching the benchmark's `expected`
field):

| metric | per pass | × 4 passes |
|---|---|---|
| successful matches (`main`'s result) | 25 | 100 |
| `match()` invocations | 2,536 | **10,144** |

### 3.4 ns/call vs. best rival

| impl | min_ns (browse) |
|---|---|
| tantalisp | 4,911,499 |
| clojure | 4,668,484 |
| racket | 319,092 |
| sbcl | **133,000** |
| chez | 148,000 |

Using `match()` calls (10,144):

| impl | ns/match-call |
|---|---|
| tantalisp | 484.1 |
| sbcl (best) | 13.1 |

**~37× slower per `match` call than sbcl** — the mildest per-call ratio of the three
symbolic benchmarks, consistent with §3.1's single-clone finding (no combinatorial
specialization tax) even though the per-call op count (§3.2) is comparable in kind (same
symbol-compare allocation tax) to boyer's.

### 3.5 Warmup cascade census

`warmup_ns[0]` = 111,788,159 ns vs. steady-state min = 4,911,499 ns → **22.8× warmup/steady
ratio** — an order of magnitude milder than boyer's 1,693× (§2.5) and well under deriv's
203× (§1.5), directly explained by the 11-clone cascade in §3.1 vs. boyer's 39 and deriv's
4-but-more-expensive-per-clone cascade. Browse's warmup is cheap **because `match` doesn't
combinatorially explode** (§3.1) — the clearest three-way contrast in this dossier: clone
*count* during warmup (11, between deriv's 4 and boyer's 39) doesn't linearly predict warmup
*ratio* (23×, far below both) — steady-state cost per call also matters, and browse's is
lower.

---

## 4. Cross-benchmark summary

| | deriv | boyer | browse |
|---|---|---|---|
| warmup clones (single call) | 4 | **39** | 11 |
| max clone fan-out for one function | 1 (deriv) | **12** (one-way-unify) | 1 (match) |
| warmup/steady ratio | 203× | **1,693×** | 23× |
| tantalisp ns/hot-call | 3,021 (deriv) | 1,129 (unify) | 484 (match) |
| best-rival ns/hot-call | 71.8 (chez) | 22.0 (sbcl) | 13.1 (sbcl) |
| slowdown per call | 42× | **51×** | 37× |
| dominant per-call cost | symbol-compare alloc (`alloc_string`+`memcpy`+`runtime_equals` per `(= (car e) 'sym)`) | same tax × 12-way type-tuple explosion | same tax, no explosion |

All three benchmarks share the identical root inefficiency at the LLVM level: **quoted
symbol comparison allocates a fresh boxed string, memcpy's a literal into it, and calls
`runtime_equals`, on every single dispatch node**, rather than comparing an interned
symbol-id or tag byte. Boyer's outlier warmup ratio is a *distinct, compounding* problem — a
combinatorial explosion of type-tuple-specific native clones for `one-way-unify`'s 3
independently-varying parameters — that deriv and browse's structurally similar recursive
matchers do not exhibit, because their calls happen to arrive with uniform argument shapes
in this benchmark's fixed workload.

---

## 5. Bug #16 probe: `(sum (map (fn [x] (if (> x 2) (* x 10) x)) (list 1 2 3 4)))`

Run on `./target/debug/tantalisp` (built via `cargo build`) with `RUST_BACKTRACE=full`.
Aborts (exit 134). Verbatim top of output + first 15 backtrace frames:

```
Loaded standard library from prelude.tlsp
PHI node operands are not the same type as the result!
  %phi_node = phi i64 [ %mul_int, %tag_ok5 ], [ %1, %bb2 ]
runtime_specialize failed for function_id=19: Function verification failed: lambda_19_21

thread 'main' (9637399) panicked at /Users/cab/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/inkwell-0.6.0/src/module.rs:1642:9:
Cloning a Module seems to segfault when module is not valid. We are preventing that here. Error: "PHI node operands are not the same type as the result!\n  %phi_node = phi i64 [ %mul_int, %tag_ok5 ], [ %1, %bb2 ]\n"
stack backtrace:
   0:        0x10f16b5fe - std::backtrace_rs::backtrace::libunwind::trace::hc4ca89a7295239a4
                               at .../library/std/src/../../backtrace/src/backtrace/libunwind.rs:117:9
   1:        0x10f16b5fe - std::backtrace_rs::backtrace::trace_unsynchronized::h63e66cdf6ffa8092
                               at .../library/std/src/../../backtrace/src/backtrace/mod.rs:66:14
   2:        0x10f16b5fe - std::sys::backtrace::_print_fmt::h72ad6723ad5a46c9
                               at .../library/std/src/sys/backtrace.rs:74:9
   3:        0x10f16b5fe - <std::sys::backtrace::BacktraceLock::print::DisplayBacktrace as core::fmt::Display>::fmt::h1eab5faade31e8b3
                               at .../library/std/src/sys/backtrace.rs:44:26
   4:        0x10f17b487 - core::fmt::rt::Argument::fmt::h7d1236c0edc1f4d8
                               at .../library/core/src/fmt/rt.rs:152:76
   5:        0x10f17b487 - core::fmt::write::h2e5a8157a38fb62d
   6:        0x10f145a05 - std::io::default_write_fmt::h949447a1a9c30d67
                               at .../library/std/src/io/mod.rs:639:11
   7:        0x10f145a05 - std::io::Write::write_fmt::h210f0dd61642ec64
                               at .../library/std/src/io/mod.rs:1994:13
   8:        0x10f14de81 - std::sys::backtrace::BacktraceLock::print::h4394e310e1daa61c
                               at .../library/std/src/sys/backtrace.rs:47:9
   9:        0x10f14de81 - std::panicking::default_hook::{{closure}}::h040345bc4c746c12
                               at .../library/std/src/panicking.rs:292:27
  10:        0x10f14dce9 - std::panicking::default_hook::hb722ebfb7bc18e8a
                               at .../library/std/src/panicking.rs:319:9
  11:        0x10f14e28b - std::panicking::panic_with_hook::h5c9dbff33bb81e8f
                               at .../library/std/src/panicking.rs:825:13
  12:        0x10f14df47 - std::panicking::panic_handler::{{closure}}::hb1d88202065b9797
                               at .../library/std/src/panicking.rs:698:13
  13:        0x10f14b3e9 - std::sys::backtrace::__rust_end_short_backtrace::hb43e94ddb92a3938
                               at .../library/std/src/sys/backtrace.rs:182:18
  14:        0x10f13c5d4 - __rustc[16f1505adc47261a]::rust_begin_unwind
                               at .../library/std/src/panicking.rs:689:5
  15:        0x10f9042cb - core::panicking::panic_fmt::h3a793735daf6e4ec
                               at .../library/core/src/panicking.rs:80:14
  16:        0x10bc155e9 - <inkwell::module::Module as core::clone::Clone>::clone::h8dc4d719c5ac716f
                               at /Users/cab/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/inkwell-0.6.0/src/module.rs:1642:9
  17:        0x10bb45474 - tantalisp::codegen::codegen::CodeGen::create_execution_engine_for_repl::h4a3491ce21c784d2
                               at /Users/cab/Dev/Compilers/tantalisp/src/codegen/codegen.rs:798:40
  18:        0x10bb44c12 - tantalisp::codegen::codegen::CodeGen::runtime_specialize_inner::ha413ad744aa4f82a
                               at /Users/cab/Dev/Compilers/tantalisp/src/codegen/codegen.rs:436:14
  19:        0x10bb425fc - tantalisp::codegen::codegen::CodeGen::runtime_specialize::h3944b7370be1f853
                               at /Users/cab/Dev/Compilers/tantalisp/src/codegen/codegen.rs:449:20
  20:        0x10bb2560a - tantalisp::codegen::codegen::specialize_trampoline::h7a28dfe76e44c50c
                               at /Users/cab/Dev/Compilers/tantalisp/src/codegen/codegen.rs:40:17
  21:        0x10ba78de6 - runtime_specialize_and_call
                               at /Users/cab/Dev/Compilers/tantalisp/src/codegen/runtime.rs:337:27
```

Real (non-symbolicated-frame) root cause, per the module-verifier message itself: the
runtime specializer builds a PHI node for the `if`'s two branches (`(* x 10)` → `mul_int`
native `i64`, vs. the bare `x` else-branch → `%1`, apparently a *different* LLVM type — the
error says the phi's incoming values don't match the result type) inside `lambda_19_21` (the
lambda passed to `map`), the module fails LLVM verification, `runtime_specialize_inner` tries
to recover by cloning the (invalid) module for a fallback path, and inkwell's `Module::clone`
guards against cloning an invalid module by panicking outright instead of segfaulting. No fix
attempted, per instructions — this pins the failure to `codegen.rs:798`
(`create_execution_engine_for_repl`) reached via `runtime_specialize_inner` at
`codegen.rs:436` failing verification on a mixed-type phi for the `if`'s then/else arms.
