# Tantalisp Benchmark Evidence Dossier — Runtime-Specialized IR + Call Arithmetic

Generated 2026-07-23, branch `feat/benchmark-harness` (compiler code at commit `655be7b`-ish,
matches `benchmarks/results/2026-07-23_655be7b_dirty-2.json`). All IR extracted via:

```
<defs from benchmarks/suite/<name>/<name>.tlsp> + ONE small call | ./target/release/tantalisp --debug > dump.txt 2>&1
grep -n 'define' dump.txt | grep -v toplevel
```

Small params used (per instructions): fib 10, tak 6 4 2, takl (listn 6/4/2), triang 10, sum-to 100.
Canonical benchmark params (fib 30, tak 18 12 6, takl listn 18/12/6, tri 100, sum-to 500000) are
used only for the call-count arithmetic in §3/§4, not for IR extraction (dump size).

Source defs (`benchmarks/suite/<name>/<name>.tlsp`):

```lisp
; fib
(def fib (fn [n] (if (< n 2) 1 (+ (fib (- n 1)) (fib (- n 2))))))
(def main (fn [] (fib 30)))

; tak
(def tak (fn [x y z]
  (if (< y x)
    (tak (tak (- x 1) y z) (tak (- y 1) z x) (tak (- z 1) x y))
    z)))
(def main (fn [] (tak 18 12 6)))

; takl
(def listn (fn [n] (if (= n 0) '() (cons n (listn (- n 1))))))
(def shorterp (fn [x y] (if y (if x (shorterp (cdr x) (cdr y)) true) false)))
(def mas (fn [x y z]
  (if (shorterp y x)
    (mas (mas (cdr x) y z) (mas (cdr y) z x) (mas (cdr z) x y))
    z)))
(def l18 (listn 18)) (def l12 (listn 12)) (def l6 (listn 6))
(def main (fn [] (mas l18 l12 l6)))

; triang
(def tri (fn [n] (if (= n 0) 0 (+ n (tri (- n 1))))))
(def main (fn [] (tri 100)))

; sum
(def sum-to (fn [n acc] (if (< n 0) acc (sum-to (- n 1) (+ n acc)))))
(def main (fn [] (sum-to 500000 0)))
```

---

## 1. FIB

### 1.1 Specialized LLVM (verbatim, `lambda_19_20`)

```llvm
define i64 @lambda_19_20(ptr %0, i64 %1) {
bb0:
  %lt = icmp slt i64 %1, 2
  br i1 %lt, label %bb1, label %bb2

bb1:                                              ; preds = %bb0
  br label %bb3

bb2:                                              ; preds = %bb0
  %sub_int = sub i64 %1, 1
  %direct_function_call = call i64 @lambda_19_20(ptr %0, i64 %sub_int)
  %sub_int1 = sub i64 %1, 2
  %direct_function_call2 = call i64 @lambda_19_20(ptr %0, i64 %sub_int1)
  %add_int = add i64 %direct_function_call, %direct_function_call2
  br label %bb3

bb3:                                              ; preds = %bb2, %bb1
  %phi_node = phi i64 [ 1, %bb1 ], [ %add_int, %bb2 ]
  ret i64 %phi_node
}
```

### 1.2 Static hot-path analysis (per invocation)

- (a) boxing/unboxing ops: **0** — arg and return are native `i64`; no `LispValLayout` GEP anywhere in the function body.
- (b) `lisp_val_incref`/`decref` calls: **0**.
- (c) allocation (`alloc_lisp_val`/`alloc_cons_cell`): **0**.
- (d) `runtime_*` calls: **0**.
- (e) dispatch: **2 direct `call i64 @lambda_19_20`** (self-recursive, statically resolved — no indirect call, no `runtime_lookup_fn`/`runtime_specialize_and_call`).
- (f) ABI: env `ptr %0` (unused/dead — never loaded), arg `i64 %1` native, return `i64` native. Fully unboxed end to end.

### 1.3 Call-count arithmetic

`fib(n)` here is 1-based (`fib(0)=fib(1)=1`). Exact recursive call count for `fib(30)` (Python mirror,
`calls[0]+=1` on every invocation including base cases): **fib(30) = 1346269, calls = 2,692,537**.

### 1.4 ns/invocation (canonical mins, `2026-07-23_655be7b_dirty-2.json`)

| impl | min_ns | ns/call |
|---|---|---|
| tantalisp | 4,431,783 | **1.646** |
| clojure | 6,419,129 | 2.384 |
| racket | 10,798,096 | 4.010 |
| sbcl | 7,113,000 | 2.642 |
| chez | 8,768,000 | 3.256 |

Tantalisp is the **fastest of all 5** on fib — consistent with a fully-native, zero-alloc, zero-refcount
self-recursive integer function. This is the specialization pipeline's best-case result.

### 1.5 Surprising

- The env parameter `ptr %0` is passed but **never used** — dead argument on every one of the 2.69M
  calls (register/stack-slot cost only, no memory traffic since it's never loaded — negligible but real).
- No surprises otherwise: this is the "ideal" output of the M2/M3 runtime specialization work.

---

## 2. TAK

### 2.1 Specialized LLVM (verbatim, `lambda_19_20`)

```llvm
define ptr @lambda_19_20(ptr %0, i64 %1, i64 %2, i64 %3) {
bb0:
  %lt = icmp slt i64 %2, %1
  br i1 %lt, label %bb1, label %bb2

bb1:                                              ; preds = %bb0
  %sub_int = sub i64 %1, 1
  %direct_function_call = call ptr @lambda_19_20(ptr %0, i64 %sub_int, i64 %2, i64 %3)
  %sub_int1 = sub i64 %2, 1
  %direct_function_call2 = call ptr @lambda_19_20(ptr %0, i64 %sub_int1, i64 %3, i64 %1)
  %sub_int3 = sub i64 %3, 1
  %direct_function_call4 = call ptr @lambda_19_20(ptr %0, i64 %sub_int3, i64 %1, i64 %2)
  %tag_ptr = getelementptr inbounds nuw %LispValLayout, ptr %direct_function_call, i32 0, i32 0
  %load_tag = load i8, ptr %tag_ptr, align 1
  %is_correct_tag = icmp eq i8 %load_tag, 0
  br i1 %is_correct_tag, label %tag_ok, label %tag_trap

bb2:                                              ; preds = %bb0
  %call_alloc_fn25 = call ptr @alloc_lisp_val()
  %tag_ptr26 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn25, i32 0, i32 0
  store i8 0, ptr %tag_ptr26, align 1
  %data_ptr27 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn25, i32 0, i32 1
  store i64 %3, ptr %data_ptr27, align 4
  br label %bb3

bb3:                                              ; preds = %bb2, %tag_ok18
  %phi_node = phi ptr [ %direct_function_call24, %tag_ok18 ], [ %call_alloc_fn25, %bb2 ]
  ret ptr %phi_node

tag_ok:                                           ; preds = %bb1
  %data_ptr = getelementptr inbounds nuw %LispValLayout, ptr %direct_function_call, i32 0, i32 1
  %load_data_ptr_as_int = load i64, ptr %data_ptr, align 4
  call void @lisp_val_decref(ptr %direct_function_call)
  %tag_ptr6 = getelementptr inbounds nuw %LispValLayout, ptr %direct_function_call2, i32 0, i32 0
  %load_tag7 = load i8, ptr %tag_ptr6, align 1
  %is_correct_tag8 = icmp eq i8 %load_tag7, 0
  br i1 %is_correct_tag8, label %tag_ok9, label %tag_trap10

tag_trap:                                         ; preds = %bb1
  call void @type_assert_error_handler(i8 %load_tag, i8 0)
  %call_alloc_fn = call ptr @alloc_lisp_val()
  %tag_ptr5 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn, i32 0, i32 0
  store i8 4, ptr %tag_ptr5, align 1
  ret ptr %call_alloc_fn

tag_ok9:                                          ; preds = %tag_ok
  %data_ptr13 = getelementptr inbounds nuw %LispValLayout, ptr %direct_function_call2, i32 0, i32 1
  %load_data_ptr_as_int14 = load i64, ptr %data_ptr13, align 4
  call void @lisp_val_decref(ptr %direct_function_call2)
  %tag_ptr15 = getelementptr inbounds nuw %LispValLayout, ptr %direct_function_call4, i32 0, i32 0
  %load_tag16 = load i8, ptr %tag_ptr15, align 1
  %is_correct_tag17 = icmp eq i8 %load_tag16, 0
  br i1 %is_correct_tag17, label %tag_ok18, label %tag_trap19

tag_trap10:                                       ; preds = %tag_ok
  call void @type_assert_error_handler(i8 %load_tag7, i8 0)
  %call_alloc_fn11 = call ptr @alloc_lisp_val()
  %tag_ptr12 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn11, i32 0, i32 0
  store i8 4, ptr %tag_ptr12, align 1
  ret ptr %call_alloc_fn11

tag_ok18:                                         ; preds = %tag_ok9
  %data_ptr22 = getelementptr inbounds nuw %LispValLayout, ptr %direct_function_call4, i32 0, i32 1
  %load_data_ptr_as_int23 = load i64, ptr %data_ptr22, align 4
  call void @lisp_val_decref(ptr %direct_function_call4)
  %direct_function_call24 = call ptr @lambda_19_20(ptr %0, i64 %load_data_ptr_as_int, i64 %load_data_ptr_as_int14, i64 %load_data_ptr_as_int23)
  br label %bb3

tag_trap19:                                       ; preds = %tag_ok9
  call void @type_assert_error_handler(i8 %load_tag16, i8 0)
  %call_alloc_fn20 = call ptr @alloc_lisp_val()
  %tag_ptr21 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn20, i32 0, i32 0
  store i8 4, ptr %tag_ptr21, align 1
  ret ptr %call_alloc_fn20
}
```

### 2.2 Static hot-path analysis (per invocation, non-base-case path bb1→tag_ok→tag_ok9→tag_ok18→bb3)

- (a) boxing/unboxing: **1 box** (base-case-only path, bb2: `alloc_lisp_val` + tag store + data store)
  + **3 unboxes** on the recursive path (GEP tag_ptr/data_ptr + load, once per nested `tak` result: `direct_function_call`, `2`, `4`).
  Every one of the 3 nested-call results is also **tag-checked** (`icmp eq i8 …, 0`) before being trusted as an Int — a runtime type assertion the compiler could not eliminate even though the callee is itself and its return is provably Int.
- (b) `lisp_val_incref`/`decref`: **3 `decref`** per non-base invocation (one per nested-call boxed result, immediately after unboxing it) and **0 incref**.
- (c) allocation: **1 `alloc_lisp_val`** — but only on the **base case** (bb2), i.e. only `z` (the leaf return) gets boxed. Recursive-case invocations do not allocate directly, but they consume 3 already-boxed values from their callees.
- (d) `runtime_*` calls: **0** (`type_assert_error_handler` and `alloc_lisp_val` are non-`runtime_`-prefixed helpers, invoked only on the trap/base paths).
- (e) dispatch: **3 direct `call ptr @lambda_19_20`** — statically resolved, no indirect call/dispatch cache involved (unlike takl's `mas`/`shorterp`, see §3).
- (f) ABI: **args are native `i64`** (`%1,%2,%3`) but **return type is `ptr` (boxed)** — the only one of the 5 benchmarks whose specialized clone still returns a heap-boxed `LispValLayout` instead of a native scalar.

### 2.3 Call-count arithmetic

Python mirror of `tak` (`calls[0]+=1` every invocation): **tak(18,12,6) = 7, calls = 63,609**.

### 2.4 ns/invocation

| impl | min_ns | ns/call |
|---|---|---|
| tantalisp | 2,691,135 | **42.307** |
| clojure | 1,119,666 | 17.602 |
| racket | 223,145 | 3.508 |
| sbcl | 173,000 | **2.720** (fastest) |
| chez | 215,000 | 3.380 |

Tantalisp is **~15.5x slower than sbcl** and ~25.7x its own fib ns/call (1.65 → 42.3) despite tak
being structurally the same shape (scalar-int recursion tree) as fib. The entire gap is explained
by §2.2: fib's clone is 0-box/0-decref/0-tag-check per call; tak's is 1-box(amortized)+3-decref+3-tag-check
per call, purely because its **return value is boxed** while fib's is native.

### 2.5 Surprising

- **Headline finding**: `tak`'s specialized clone has identical scalar-only logic to `fib`'s
  (compare two ints, subtract, recurse, combine) yet returns `ptr` instead of `i64`. This forces:
  a per-call `alloc_lisp_val` on every leaf, and a decref+tag-check "re-import" of every nested
  recursive result before it can be used as a plain integer for the next comparison/subtraction —
  even though the callee is *itself*, i.e. the compiler already has full knowledge that the boxed
  value's tag is always `0` (Int). This looks like a live type-vs-representation gap: `tak`'s
  self-composition pattern (`(tak (tak …) (tak …) (tak …))` — a call whose *arguments* are the
  results of sibling calls to the same function) evidently defeats whatever inference path lets
  fib's `(+ (fib …) (fib …))` conclude a native `i64` return. Given this session is on
  `feat/type-vs-representation`, this is squarely on-topic for that branch's follow-up work.
- Env arg `ptr %0` is dead again (never loaded), same as fib.

---

## 3. TAKL

### 3.1 Specialized LLVM

Only **one** function among `listn`/`shorterp`/`mas` gets a distinct native LLVM clone: `listn`
(the only one with a scalar `Int` parameter). `shorterp`/`mas` operate purely on `List` args, whose
canonical representation is already a boxed pointer — so "specialization" for them is a no-op ABI
match; **no new LLVM function is ever emitted for them** in the dump (grep for `@lambda_20`/`@lambda_21`/`@f20(`/`@f21(` over the full 83k-line dump returns zero hits — confirmed empirically, not inferred).
The debug log's own registration trace confirms this directly:

```
Registering: f.id=FunctionId(25), f.name=lambda_21_25, params=[List, List, List], llvm_params=[(Any, Boxed), (List, Boxed), (List, Boxed), (List, Boxed)]
Registering: f.id=FunctionId(23), f.name=lambda_21_23, params=[List, List, List], llvm_params=[(Any, Boxed), (List, Boxed), (List, Boxed), (List, Boxed)]
Registering: f.id=FunctionId(24), f.name=lambda_20_24, params=[List, List], llvm_params=[(Any, Boxed), (List, Boxed), (List, Boxed)]
```

`(List, Boxed)` for every arg on all three "specializations" — identical to the generic Any/Boxed
form compiled at `def`-time, so the dispatch cache resolves straight back to the original compiled
body every time. `mas`/`shorterp` recursion is *never lowered to a monomorphic native clone*; every
call site (including the top-level entry) goes through:

```llvm
define ptr @"<toplevel>"() {
bb0:
  %load_global  = call ptr @runtime_get_var(ptr inttoptr (i64 105553160049184 to ptr), i64 19)   ; mas
  %load_global1 = call ptr @runtime_get_var(ptr inttoptr (i64 105553160049184 to ptr), i64 20)    ; l18
  %load_global2 = call ptr @runtime_get_var(ptr inttoptr (i64 105553160049184 to ptr), i64 21)    ; l12
  %load_global3 = call ptr @runtime_get_var(ptr inttoptr (i64 105553160049184 to ptr), i64 22)    ; l6
  %tag_ptr = getelementptr inbounds nuw %LispValLayout, ptr %load_global, i32 0, i32 0
  %load_tag = load i8, ptr %tag_ptr, align 1
  %callee_is_lambda = icmp eq i8 %load_tag, 5
  br i1 %callee_is_lambda, label %indirect_call, label %not_a_function

indirect_call:
  ; re-check tag (redundant with above), branch tag_ok/tag_trap
  ...
tag_ok:
  %data_ptr = getelementptr inbounds nuw %LispValLayout, ptr %load_global, i32 0, i32 1
  %load_data_ptr_as_int = load i64, ptr %data_ptr, align 4
  %int_data_to_ptr = inttoptr i64 %load_data_ptr_as_int to ptr
  %closure_function_id = getelementptr inbounds nuw %ClosureLayout, ptr %int_data_to_ptr, i32 0, i32 0
  %load_function_id = load i32, ptr %closure_function_id, align 4
  %args_array = alloca ptr, i32 3, align 8
  store ptr %load_global1, ptr %arg_slot_0
  store ptr %load_global2, ptr %arg_slot_1
  store ptr %load_global3, ptr %arg_slot_2
  %specialize_and_call = call ptr @runtime_specialize_and_call(
      ptr inttoptr (i64 105553158013600 to ptr),   ; dispatch_cache
      ptr inttoptr (i64 105553160049536 to ptr),   ; fn_table
      ptr inttoptr (i64 105553162142672 to ptr),   ; compiler_handle
      ptr %int_data_to_ptr, i32 %load_function_id, ptr %args_array, i32 3)
  br label %call_merge

call_merge:
  %call_result = phi ptr [ %specialize_and_call, %tag_ok ], [ %not_a_function7, %not_a_function ]
  call void @lisp_val_decref(ptr %load_global1)
  call void @lisp_val_decref(ptr %load_global2)
  call void @lisp_val_decref(ptr %load_global3)
  call void @lisp_val_decref(ptr %load_global)
  call void @lisp_val_incref(ptr %call_result)
  ret ptr %call_result
}
```

(This is the top-level call site only — `--debug` does not print IR for functions the
`JitCompilerHandle` specializes mid-execution via `runtime_specialize_and_call`, i.e. any native
clone of `mas`/`shorterp`'s **internal recursive self-calls**, if one existed, would be silent in
this dump. Given the `(List, Boxed)` registration entries above show no ABI change was needed,
the most consistent reading is that `mas`/`shorterp` recursive calls also route back through
`runtime_specialize_and_call`/the dispatch cache rather than a direct `call` — i.e., **every**
`mas`/`shorterp` invocation, not just the outer one, pays indirect-dispatch overhead. This is
inferred from the absence of any compiled clone, not independently instrumented — flagged as the
one non-fully-verbatim claim in this dossier.)

`listn`'s native clone (`lambda_19_22`, verbatim):

```llvm
define ptr @lambda_19_22(ptr %0, i64 %1) {
bb0:
  %eq = icmp eq i64 %1, 0
  br i1 %eq, label %bb1, label %bb2

bb1:                                              ; preds = %bb0
  %call_alloc_fn = call ptr @alloc_lisp_val()
  %tag_ptr = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn, i32 0, i32 0
  store i8 4, ptr %tag_ptr, align 1
  br label %bb3

bb2:                                              ; preds = %bb0
  %sub_int = sub i64 %1, 1
  %direct_function_call = call ptr @lambda_19_22(ptr %0, i64 %sub_int)
  %call_alloc_fn1 = call ptr @alloc_lisp_val()
  %tag_ptr2 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn1, i32 0, i32 0
  store i8 0, ptr %tag_ptr2, align 1
  %data_ptr = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn1, i32 0, i32 1
  store i64 %1, ptr %data_ptr, align 4
  %call_alloc_fn3 = call ptr @alloc_cons_cell()
  %cons_head_ptr = getelementptr inbounds nuw %ConsCellLayout, ptr %call_alloc_fn3, i32 0, i32 0
  store ptr %call_alloc_fn1, ptr %cons_head_ptr, align 8
  %cons_head_ptr4 = getelementptr inbounds nuw %ConsCellLayout, ptr %call_alloc_fn3, i32 0, i32 1
  store ptr %direct_function_call, ptr %cons_head_ptr4, align 8
  %call_alloc_fn5 = call ptr @alloc_lisp_val()
  %tag_ptr6 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn5, i32 0, i32 0
  store i8 3, ptr %tag_ptr6, align 1
  %data_ptr7 = getelementptr inbounds nuw %LispValLayout, ptr %call_alloc_fn5, i32 0, i32 1
  store ptr %call_alloc_fn3, ptr %data_ptr7, align 8
  call void @lisp_val_incref(ptr %direct_function_call)
  br label %bb3

bb3:                                              ; preds = %bb2, %bb1
  %phi_node = phi ptr [ %call_alloc_fn, %bb1 ], [ %call_alloc_fn5, %bb2 ]
  ret ptr %phi_node
}
```

### 3.2 Static hot-path analysis

- `listn` (per non-base call): (a) **3 `alloc_lisp_val`** (nil-box not taken; Int-box for `n`, list-tag box, +1 for base case only on the leaf) — concretely: base case = 1 alloc (nil), recursive case = 3 allocs (boxed Int cell, boxed List-tag cell) + **1 `alloc_cons_cell`**; (b) **1 `incref`**, 0 decref; (d) 0 `runtime_*` calls; (e) 1 direct self-`call`; (f) arg native `i64`, return `ptr` (boxed List — inherent, List has no native scalar form).
- `mas`/`shorterp` (per invocation, from the one observed call site): (a) tag-check ×2 (redundant double-check of the same tag) + 1 unbox (closure fn-id) per call; (b) **4 decref + 1 incref** at the top-level call site (arithmetic: decref each of the 3 args + the callee closure, incref the result) — if recursive calls follow the same shape (unverified per §3.1 caveat), this multiplies by call count; (c) 0 new allocation at the call site itself (list construction cost lives inside `cdr`, not shown); (d) `runtime_get_var` ×4, `runtime_specialize_and_call` ×1 (per call site); (e) **fully indirect dispatch** — no direct `call @lambda_...` for `mas`/`shorterp` exists anywhere in the dump; (f) args/return `ptr` throughout (List's native form).

### 3.3 Call-count arithmetic

`l18,l12,l6 = listn(18/12/6)` are defined **once**, outside `main`, so they are built once during
setup, not once per benchmark iteration (the harness presumably times repeated `(main)` calls, and
`main` only calls `mas`). Python mirror of `mas`/`shorterp` (`listn` calls excluded from the
per-iteration count — 19+13+7=39 amortized-once calls):

**mas(l18,l12,l6) result = (7 6 5 4 3 2 1); mas calls = 63,609; shorterp calls = 473,059**
(mas count is identical to tak's count — same recursive shape/parameters 18/12/6 driving both).
Combined per-iteration invocations: **536,668**.

### 3.4 ns/invocation

| impl | min_ns | ns/call (combined mas+shorterp) |
|---|---|---|
| tantalisp | 6,825,480 | 12.718 |
| clojure | 6,346,720 | 11.826 |
| racket | 1,357,178 | 2.529 |
| sbcl | 1,197,000 | 2.230 |
| chez | 807,000 | **1.504** (fastest) |

Tantalisp is **~8.5x slower than chez**, but notably its ns/call here (12.7) is *lower* than tak's
(42.3) despite doing strictly more work per call (list traversal + structural recursion vs pure
scalar arithmetic) — because List's canonical representation already **is** the boxed pointer, so
there is no representation mismatch to pay for; the cost here is inherent linked-list traversal +
refcounting, not a specialization defect.

### 3.5 Surprising

- `mas`/`shorterp` are **never given a native monomorphic clone** — despite 536K calls at the
  canonical benchmark size, every one goes through `runtime_get_var`/`runtime_specialize_and_call`-
  style dynamic dispatch (as least at the entry point; recursive-call behavior unverified, see caveat
  in §3.1). This is a legitimate missing-specialization gap, just one that happens to be cheap
  because List args were already boxed-native.
- The top-level call site double-checks the callee's tag (`icmp eq i8 …, 5`) twice in a row
  (`bb0` and `indirect_call`) — dead redundant check.
- 4 decref + 1 incref per outer call for a 3-arg + callee-closure invocation — refcount traffic
  proportional to arity, expected but worth noting as the baseline "boxed call" tax that `listn`
  and `tak`'s recursive results also pay per §2/§3.

---

## 4. TRIANG

### 4.1 Specialized LLVM (verbatim, `lambda_19_20`)

```llvm
define i64 @lambda_19_20(ptr %0, i64 %1) {
bb0:
  %eq = icmp eq i64 %1, 0
  br i1 %eq, label %bb1, label %bb2

bb1:                                              ; preds = %bb0
  br label %bb3

bb2:                                              ; preds = %bb0
  %sub_int = sub i64 %1, 1
  %direct_function_call = call i64 @lambda_19_20(ptr %0, i64 %sub_int)
  %add_int = add i64 %1, %direct_function_call
  br label %bb3

bb3:                                              ; preds = %bb2, %bb1
  %phi_node = phi i64 [ 0, %bb1 ], [ %add_int, %bb2 ]
  ret i64 %phi_node
}
```

### 4.2 Static hot-path analysis

- (a) boxing/unboxing: **0**. (b) incref/decref: **0**. (c) allocation: **0**. (d) `runtime_*`: **0**.
- (e) **1 direct `call i64 @lambda_19_20`** self-recursive. (f) native `i64` arg and return throughout.
- Structurally identical in shape/cleanliness to fib's clone (§1) — the simplest possible
  linear-recursion case, and it shows.

### 4.3 Call-count arithmetic

`tri(100)`: linear recursion, n=100 down to 0 inclusive → **101 invocations**.

### 4.4 ns/invocation

| impl | min_ns | ns/call |
|---|---|---|
| tantalisp | 710 | **7.03** |
| clojure | 8,615 | 85.30 |
| racket | 0 | 0.00 (clock-resolution floor, not a real measurement) |
| sbcl | 1,000 | 9.90 |
| chez | 0 | 0.00 (clock-resolution floor) |

Absolute times here (sub-microsecond) are at or near timer-granularity for several impls (racket,
chez both report literal `0 ns`) — this benchmark's total runtime is too small at n=100 for the
harness's clock resolution to distinguish. Tantalisp's 710ns/101-calls ≈ 7ns/call is directionally
consistent with the zero-box/zero-alloc IR in §4.1 (same ballpark as fib's 1.6ns, difference plausibly
call-overhead/measurement noise at this scale) but should not be over-interpreted quantitatively.

### 4.5 Surprising

- Nothing at the IR level — clean native recursion, identical shape to fib. The only surprise is
  the *measurement*, not the code: the benchmark is too fast for several rivals' clocks to resolve,
  which weakens confidence in any ns/call comparison for this specific benchmark.

---

## 5. SUM

### 5.1 Specialized LLVM (verbatim, `lambda_19_20`)

```llvm
define i64 @lambda_19_20(ptr %0, i64 %1, i64 %2) {
bb0:
  %lt = icmp slt i64 %1, 0
  br i1 %lt, label %bb1, label %bb2

bb1:                                              ; preds = %bb0
  br label %bb3

bb2:                                              ; preds = %bb0
  %sub_int = sub i64 %1, 1
  %add_int = add i64 %1, %2
  %direct_function_call = call i64 @lambda_19_20(ptr %0, i64 %sub_int, i64 %add_int)
  br label %bb3

bb3:                                              ; preds = %bb2, %bb1
  %phi_node = phi i64 [ %2, %bb1 ], [ %direct_function_call, %bb2 ]
  ret i64 %phi_node
}
```

### 5.2 Static hot-path analysis

- (a) boxing/unboxing: **0**. (b) incref/decref: **0**. (c) allocation: **0**. (d) `runtime_*`: **0**.
- (e) **1 direct `call i64 @lambda_19_20`**, genuine tail-recursive call — but note this is a real
  LLVM `call` in tail position, **not** rewritten to a jump/loop (no `tail call` marker, no loop
  back-edge into `bb0`). This is exactly the "DIV2 / no TCO" bug class from `CLAUDE.md`: at the
  benchmark's canonical `n=500000`, this constructs a **500,000-deep native call stack** every run.
- (f) native `i64` args/return throughout — as clean as fib/triang at the boxing level, but pays a
  stack-frame-per-iteration cost that a real loop wouldn't.

### 5.3 Call-count arithmetic

`sum-to(500000, 0)`: counts down from 500000 to -1 inclusive (base case fires at n=-1) →
**500,002 invocations**.

### 5.4 ns/invocation

| impl | min_ns | ns/call |
|---|---|---|
| tantalisp | 2,354,814 | 4.710 |
| clojure | 403,226 | **0.806** (fastest) |
| racket | 1,513,184 | 3.026 |
| sbcl | 1,084,000 | 2.168 |
| chez | 818,000 | 1.636 |

Tantalisp is **~5.8x slower than clojure** here despite the identical zero-box/zero-alloc IR shape
to fib (1.65 ns/call) and triang (7.0 ns/call, noisy) — 4.71 ns/call is ~2.9x fib's cost for an
arguably *simpler* per-node body (one comparison, one sub, one add, one tail call vs fib's two
recursive calls + add). The likely explanation is §5.2's real stack frame per call: clojure (and
likely the other rivals) compile `sum-to`'s tail call into an actual loop (`recur`/TCO), so their
"call count" is really iteration count with ~0 call overhead, while tantalisp pays a genuine
call/ret/stack-frame cost 500,002 times with no compensating TCO.

### 5.5 Surprising

- This is the clearest *causal* link in the dossier back to the open `CLAUDE.md` bug ("DIV2 / no
  TCO"): `sum-to` has the exact same tail-recursive `(f (- n 1) (+ n acc))` shape as `div2-iter`.
  It didn't stack-overflow at n=500,000 (matching the `CLAUDE.md` note that codegen_v2's leaner
  frames pushed the overflow threshold well past 1M), but the missing TCO still shows up as a
  measurable per-call tax even in a benchmark that completes successfully.

---

## 6. Cross-benchmark summary table

| bench | hot fn sig | box/unbox per call | incref/decref | alloc | runtime_* calls | dispatch | args/ret rep | tantalisp ns/call | best rival | rival ns/call | slowdown |
|---|---|---|---|---|---|---|---|---|---|---|---|
| fib | `i64 @lambda_19_20(ptr, i64) -> i64` | 0 | 0 | 0 | 0 | direct self-call | native/native | 1.646 | tantalisp | 1.646 | 1x (**fastest overall**) |
| tak | `ptr @lambda_19_20(ptr, i64,i64,i64) -> ptr` | 1 box (amortized) + 3 unbox + 3 tag-check | 3 decref/call | 1 alloc_lisp_val (leaf only) | 0 | direct self-call | native args / **boxed return** | 42.307 | sbcl | 2.720 | 15.5x |
| takl (mas+shorterp) | none compiled — dynamic dispatch only | tag-check ×2 + unbox fn-id | 4 decref+1 incref /outer call | 0 (at call site) | `runtime_get_var`×4, `runtime_specialize_and_call`×1 | **fully indirect**, no native clone | boxed/boxed (List's native form) | 12.718 | chez | 1.504 | 8.5x |
| triang | `i64 @lambda_19_20(ptr, i64) -> i64` | 0 | 0 | 0 | 0 | direct self-call | native/native | 7.03 (noisy, sub-µs) | racket/chez | ~0 (clock floor) | n/a — unreliable at this scale |
| sum | `i64 @lambda_19_20(ptr, i64,i64) -> i64` | 0 | 0 | 0 | 0 | direct self-call, **no TCO** (real call, 500K-deep stack) | native/native | 4.710 | clojure | 0.806 | 5.8x |

## 7. One-line bottleneck hypotheses

- **fib**: no bottleneck — fully specialized, beats every rival.
- **tak**: return-value boxing bug — self-recursive Int function returns `ptr` instead of `i64`,
  forcing a box+3×(decref+tag-check) tax absent from fib despite identical logic shape.
- **takl**: missing specialization — `mas`/`shorterp` never get compiled to a native clone and pay
  full dynamic-dispatch overhead (`runtime_get_var`/`runtime_specialize_and_call`) on every call,
  though the cost is muted because List's native rep is already a boxed pointer.
- **triang**: no reliable bottleneck signal — benchmark too fast for cross-impl timer resolution.
- **sum**: missing tail-call optimization — clean unboxed IR but a genuine `call` (not a loop) per
  iteration, same root cause as the open DIV2 bug, costing ~3x fib's per-call overhead for less work.
