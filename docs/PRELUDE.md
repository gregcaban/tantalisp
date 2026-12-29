# The Tantalisp Standard Library

`core.tlsp` (protocols and their built-in implementations) and `prelude.tlsp`
(this library) are loaded automatically at startup into the `core` namespace,
which every namespace refers — so all of these names resolve bare, everywhere.

Everything here is written **in Tantalisp**, driven by the core protocols
(`Seqable`, `Seq`, `Reducible`, `Counted`, `Conjable`, `Ord`, …). That is why
a single `map` works over lists, vectors, strings, maps, sets and any user
type with a `Seqable` impl — and why adding an impl to your own `deftype`
brings the whole library with it.

The design rationale, the full clojure.core cross-check, and the list of what
is deliberately out of scope live in `proposals/core-stdlib.md`.

---

## Differences from Clojure worth knowing up front

| | |
| --- | --- |
| `'()` **is** `nil` | The empty list is falsey and identical to nil. `(if '() :y :n)` → `:n`. Nil-punning is the `Seq` protocol's law here. |
| `rest` ≡ `next` | Both nil-pun at the end of a sequence. |
| Lazy sources | `(range …)`, `(repeat x)`, `(iterate f x)` and `(cycle coll)` are lazy and may be infinite; see [Generate](#generate-lazy-sources). `repeat-n` and `repeatedly-n` are Clojure's `(repeat n x)` and `(repeatedly n f)`. |
| `(= 2 2.0)` is `false` | `=` is type-strict. Use `==` for numeric comparison across Int/Float. |
| `vec` is Clojure's `vector` | `(vec 1 2 3)` → `[1 2 3]`. To convert a collection, use `(into [] coll)`. `vector` is also defined as the same constructor. |
| `case` is O(n) | It expands to a `cond` of `=` tests, not a jump table. Semantics are Clojure's. |
| Keywords are not callable | Use `(get m :k)`, not `(:k m)`. |
| No `apply` | Use `reduce`: `(reduce + 0 xs)` rather than `(apply + xs)`. |
| No destructuring | `fn` and `let` bind bare symbols (optionally annotated, `x@Int`). |
| Builtins are not first-class | Only binary arithmetic and comparison operators can be passed as values. Write `(remove (fn [x] (nil? x)) xs)`, not `(remove nil? xs)`. |
| `partial` beyond one arg | Safe on your own functions; **not** on builtins — `((partial + 10 20) 5)` silently returns 30. |

Tantalisp keeps five older spellings alongside the Clojure names:
`length` (= `count`), `any` (≈ `some`, but returns a Bool), `all` (= `every?`),
`append` (= two-argument `concat`), and `sum` (= `(reduce + 0 …)`).

---

## Control flow

```clojure
(and 1 2 3)          ; => 3      — yields the last truthy form
(or nil 2)           ; => 2      — yields the first truthy form
(not nil)            ; => true

(cond (> x 10) :big
      (> x 5)  :medium
      :else    :small)

(case x 1 :one 2 :two :other)
(condp = x 1 :one 2 :two :other)

(when-not done? (println "still going"))
(if-not done? :working :finished)

(if-let   [v (get m :k)] (* v 2) :missing)
(when-let [v (get m :k)] (* v 2))
(if-some  [v (get m :k)] :present :absent)   ; tests nil, so `false` passes
(when-first [x coll] (println x))
```

`comment` discards its body. `declare` forward-declares names as nil.
`defn-` is an alias for `defn` (there is no privacy system). `assert` reports
a failure but cannot abort — there is no `throw`. `time` prints elapsed
nanoseconds and returns the value.

### Threading

```clojure
(-> 5 (* 2) (+ 1))              ; => 11   thread FIRST
(->> 5 (- 20))                  ; => 15   thread LAST
(some-> nil (+ 1))              ; => nil  stops at the first nil
(as-> 5 v (* v 2) (+ v 1))      ; => 11   bind explicitly
(cond-> 5 true (+ 1) false (* 100))   ; => 6
(doto coll (println))           ; thread first, return the original
```

---

## Numbers

```clojure
(inc 1) (dec 5)                 ; => 2, 4
(abs -3)                        ; => 3
(max 1 5 3) (min 4 2 9)         ; => 5, 2      variadic
(quot 7 2) (rem 7 2)            ; => 3, 1      rem takes the dividend's sign
(compare 1 2)                   ; => -1        works on anything with an Ord impl
(min-key abs -3 2) (max-key abs -3 2)
(== 2 2.0)                      ; => true      numeric equality across the tower
(not= 1 2)                      ; => true
```

Predicates: `zero?` `pos?` `neg?` `even?` `odd?` `number?` `int?` `float?`
`integer?` `double?` `pos-int?` `neg-int?` `nat-int?`.

---

## Predicates

`nil?` `some?` `true?` `false?` `boolean` `boolean?` `bool?` `string?`
`symbol?` `keyword?` `char?` `fn?` `ifn?` `map?` `vector?` `set?` `list?`
`coll?` `seq?` `sequential?` `associative?` `any?`

`seqable?` `counted?` `indexed?` `reducible?` are written with `satisfies?`,
so they answer honestly for user types as impls are registered.

---

## Functions

```clojure
(identity 7)                    ; => 7
((constantly 3) 99)             ; => 3
((comp inc inc) 1)              ; => 3
((complement zero?) 1)          ; => true
((partial + 10) 5)              ; => 15    one pre-bound arg is always safe
((fnil inc 0) nil)              ; => 1
((juxt inc dec) 5)              ; => [6 4]
((every-pred pos? even?) 4)     ; => true
((some-fn neg? even?) 4)        ; => true
```

All returned functions take one argument.

---

## Sequences

Every function below accepts anything `Seqable` — list, vector, string, map,
set, or your own type.

### Eager or lazy: it follows the argument

A sequence function is lazy when its argument is.

| the argument is… | the function… | the answer is… |
| --- | --- | --- |
| a list, vector, string, map or set | runs at once | a list, with its element type inferred (`(map inc [1 2 3])` is a `List<Int>`) |
| a lazy seq: a source (`range`, `repeat`, `iterate`, `cycle`), a view, a `Cons`, or `(lazy coll)` | does no work | a *view*: a small record (`Mapped`, `Filtered`, `Taken`, `Concat`, …) holding the function and the source |

```clojure
(map inc (list 1 2 3))                  ; => (2 3 4), a list, built now
(map inc (range))                       ; a view; nothing has run
(take 3 (map inc (range)))              ; => (1 2 3)
(first (filter big? (lazy v)))          ; stops at the first match
(first (filter big? v))                 ; same answer, filters all of v first
(reduce + 0 (filter even? (map inc (range 1000000))))   ; one loop, no intermediate seq
```

- **`(lazy coll)`** opts an eager collection in. It is the collection itself
  when that is already lazy.
- **A view does not remember.** Walking it computes each element; walking it
  twice computes twice, and calls the function twice. `(doall v)` is the
  realized list.
- **`reduce` over a view is a loop over its source.** `reduce`, `into`,
  `count`, `mapv`, `filterv`, `doall`, `dorun`, `run!`, `frequencies` and
  `group-by` step no cursor and build no intermediate sequence.
- **Several collections**: `concat`, `interleave`, `map2` and `mapcat` (when
  its function answers lazy seqs) are lazy when any collection is.
- `seq?`, `sequential?` and `coll?` answer as in Clojure: a range, a view, a
  `Cons`, a lazy-seq and a vector's or string's seq are all three; a vector
  is sequential and a collection but not a seq; a string is none of them.
- `concat` and `mapcat` take any seqable collection: a set, a map and a
  string contribute the elements of their seq.
- **`cons`** onto a list is a list. Onto any other sequence or collection it
  is a `Cons` record, which is lazy: `(map f (cons x a-vector))` is a view.
- `(seq "ab")` is a seq of chars, `(\a \b)`, and is `=` to `(list \a \b)`;
  the string `"ab"` itself is not, as in Clojure. A list, a vector and any
  seq are `=` when their elements are.
- A view prints, counts and compares (`=`) as the sequence of its elements.
  `(lazy? x)` and `(type x)` say what a value is; `(inferred-type expr)` says
  what the compiler knows.
- The elements of a view are untyped (`Any`) to the compiler. A pipeline that
  wants typed elements starts from a collection: `(into [] (range n))` is a
  `Vector<Int>`, `(doall (range n))` a `List<Int>`.
- A user sequence type is eager until it says otherwise:
  `(extend-type MySeq IsLazy (lazy? [s] true))`.
- Stacking views without end (a loop that wraps its accumulator in one more
  `concat` or `filter` each time) is an error that names `doall`, not a crash.
- `map2` is Clojure's two-collection `map`. `chunked-seq?` is always false:
  there is no chunking.
- Under `--interpreter` everything is eager and `lazy?` is always false.

### What the compiler says about the choice

Each arm has one behaviour that is correct and silently expensive. The
compiler names it where it can see it; a `warning:` is probably a mistake, a
`hint:` is a cost.

| written | level | says |
| --- | --- | --- |
| `(first (filter p v))`, `(take 2 (map f xs))`, and `second`, `nth`, `some`, `take-while` over a transformer of a list, vector, string, map or set | hint | the transformer processes every element first; `(lazy coll)` avoids it |
| `(reduce + 0 (map f (range n)))`: a reducing consumer over a pipeline that starts from `(range …)` with a bound of 1000 or more, or a bound that is not a literal | hint | the elements are untyped; `(into [] (range n))` is the typed collection |
| a view whose result is not used: `(do (map f xs) …)` | warning | nothing runs; use `doseq` or `run!` |
| a local bound to a view and read twice | warning | it is traversed twice; bind `(doall …)` or `(lazy-seq …)` |
| `(def name <view>)`, unless the view's source has no end | hint | every use recomputes it; `(def name (doall …))` |
| `(doall s)` with its result unused, `s` a view | warning | `s` is still a view |
| a sequence as a condition: `(if (filter p s) …)` | warning | always truthy; ask `(not (empty? …))` |
| `rest` on a view inside a loop | hint | a runtime dispatch per layer per step; `reduce`, or `(doall …)` first |
| arithmetic on a captured variable inside a `lazy-seq` body | hint | names the capture and `(let [i@Int i] …)` |

They are decided from types within one function, so a pipeline split across
two functions is not seen. A top-level `(def xs (range 3))` is known to be a
range by the forms after it.

### Access

```clojure
(first coll) (rest coll) (next coll) (second coll) (last coll) (butlast coll)
(ffirst coll) (fnext coll) (nfirst coll) (nnext coll)
(nth coll 2) (count coll) (empty? coll)
(empty coll)        ; an empty collection of the SAME kind
(not-empty coll)    ; the collection, or nil if it is empty
```

### Transform

```clojure
(map inc [1 2 3])                       ; => (2 3 4)
(mapv inc [1 2])                        ; => [2 3]
(map-indexed (fn [i x] [i x]) [:a :b])  ; => ([0 :a] [1 :b])
(mapcat (fn [x] (list x x)) [1 2])      ; => (1 1 2 2)
(filter even? [1 2 3 4])                ; => (2 4)
(filterv even? [1 2 3 4])               ; => [2 4]
(remove even? [1 2 3 4])                ; => (1 3)
(keep (fn [x] (if (even? x) x nil)) [1 2 3 4])   ; => (2 4)
(keep-indexed f coll)
(replace {1 :one} [1 2])                ; => (:one 2)
(reverse [1 2 3])                       ; => (3 2 1)
```

### Slice and partition

```clojure
(take 2 coll) (drop 2 coll)
(take-while pred coll) (drop-while pred coll)
(take-last 2 coll) (drop-last 1 coll) (take-nth 2 coll)
(nthrest coll 2) (nthnext coll 2)
(split-at 2 [1 2 3])                    ; => [(1 2) (3)]
(split-with even? [2 4 5])              ; => [(2 4) (5)]
(subvec [1 2 3 4] 1 3)                  ; => [2 3]

(partition 2 [1 2 3 4 5])               ; => ((1 2) (3 4))
(partition 2 1 [1 2 3])                 ; => ((1 2) (2 3))     n, step, coll
(partition-all 2 [1 2 3])               ; => ((1 2) (3))
(partition-by even? [1 3 2 4 5])        ; => ((1 3) (2 4) (5))
(interpose 0 [1 2 3])                   ; => (1 0 2 0 3)
(interleave [1 2] [:a :b])              ; => (1 :a 2 :b)
```

### Reduce and build

```clojure
(reduce + 0 [1 2 3])                    ; => 6
(reductions + 0 [1 2 3])                ; => (0 1 3 6)
(reduce-kv (fn [acc k v] (+ acc v)) 0 {:a 1 :b 2})   ; => 3
(into [] '(1 2))                        ; => [1 2]     builds into ANY collection
(into #{} [1 1 2])                      ; => #{1 2}
(set coll) (vector 1 2 3)
(list* 1 [2 3])                         ; => (1 2 3)
(zipmap [:a :b] [1 2])                  ; => {:a 1 :b 2}
(run! println coll)                     ; side effects, returns nil
(doseq [x coll] (println x))
(dotimes [i 3] (println i))
```

`for` and `doseq` take Clojure's bindings: several collections, the
rightmost varying fastest, and `:when`, `:let` and `:while` after any of them.

```clojure
(for [x [1 2] y [:a :b]] [x y])         ; => ([1 :a] [1 :b] [2 :a] [2 :b])
(for [x (range 6) :when (even? x)] x)   ; => (0 2 4)
(for [x (range) :when (odd? x) :let [y (* x x)] :while (< y 100)] y)
                                        ; => (1 9 25 49 81)
(doseq [x (range 3) y (range x) :when (odd? (+ x y))] (println x y))
```

- `for` *is* the sequence functions it describes (`map`, `mapcat`, `filter`,
  `take-while`), so it follows its collections: a list over lists and vectors,
  a view when its first collection is lazy or an inner one is.
  `(take 3 (for [x [1 2] y (range)] [x y]))` answers.
- `:while` ends the binding it follows. The `:when` and `:let` forms written
  before it in that binding are evaluated twice for the elements that pass.
- `doseq` builds nothing: each binding is a reduction for effect, so a lazy
  collection is consumed by its source's own loop. It answers nil.

A reducing function stops its reduction by answering `(reduced x)`; `reduce`
then answers `x`. Every collection, source and view stops on it, so a
reduction over a sequence without end can end:

```clojure
(reduce (fn [acc x] (if (> x 3) (reduced acc) (+ acc x))) 0 (range))   ; => 6
(reduced? (reduced 1))                  ; => true
(unreduced (reduced 5))                 ; => 5 ; (unreduced 5) is 5
```

- `take`, `take-while`, `some`, `every?` and `nth` over a lazy seq use it:
  `(reduce + 0 (take 5 (map inc (range))))` is one loop over the range that
  stops after five elements.
- An ordinary reduce pays nothing for it: where the reducing function cannot
  answer a `Reduced` (`(reduce + 0 xs)`), no check is compiled.
- A `Reducible` row of your own must make the check after each step:
  `(let [a (rf acc x)] (if (reduced? a) (unreduced a) …))`. A row that does
  not runs to the end of its collection.
- `reduced?` is a builtin predicate like `int?`: call it, do not pass it.

`(doall coll)` answers a realized sequence: a list, vector, string, map or
set is itself, and a lazy source is a new list of its elements
(`(doall (range 5))` is a `List<Int>`). `(dorun coll)` traverses for effect
and answers nil.

### Search and test

```clojure
(some even? [1 3 4])                    ; => true   the first truthy (pred x)
(every? even? [2 4])                    ; => true
(not-any? even? [1 3]) (not-every? even? [2 3])
(distinct [1 2 1 3])                    ; => (1 2 3)
(distinct? coll) (dedupe [1 1 2])
(flatten [1 [2 [3]]])                   ; => (1 2 3)
(frequencies [:a :b :a])                ; => {:a 2 :b 1}
(group-by even? [1 2 3 4])              ; => {false (1 3) true (2 4)}
```

### Order

```clojure
(sort [3 1 2])                          ; => (1 2 3)
(sort-by (fn [x] (- 0 x)) [1 3 2])      ; => (3 2 1)
(sort-with > [1 3 2])                   ; => (3 2 1)   explicit comparator
```

Merge sort, driven by `Ord`'s `<` — so it sorts anything with an `Ord` impl.

### Generate (lazy sources)

```clojure
(range)                                 ; 0 1 2 … without end
(range 5)                               ; => (0 1 2 3 4)
(range 2 5)                             ; => (2 3 4)
(range 0 10 3)                          ; => (0 3 6 9)
(range 5 0 -2)                          ; => (5 3 1)
(repeat :x)                             ; :x :x :x … without end
(repeat-n 3 :x)                         ; => (:x :x :x)
(iterate inc 0)                         ; 0 1 2 … ; f must be free of side effects
(cycle [1 2])                           ; 1 2 1 2 … ; (cycle []) is ()
(repeatedly f)                          ; (f) (f) … ; remembered, see lazy-seq
(repeatedly-n 3 f)
(tree-seq branch? children node)        ; always lazy
```

A source is a small record (`Range`, `Naturals`, `Repeat`, `Iterate`,
`Cycle`), not a list: creating one does no work, whatever its length, and
`(count (range 1000000000))` answers at once. It prints, counts and compares
as the sequence of its elements, and `(first (range n))` is an `Int` to the
type system. Take a bounded piece of an unbounded one with `take`.

- `(into [] (range n))` and `(doall (range n))` are the eager collections.
- `(lazy? x)` says whether a value is a lazy seq.
- `range-from` and `range-step` are the functions behind the two- and
  three-argument calls and still work under those names.
- The counted forms `(iterate n f x)` and `(cycle n coll)` are gone:
  write `(take n (iterate f x))`.
- Under `--interpreter`, `range` builds a list and the unbounded sources are
  an error.

### lazy-seq: computed once, when asked

```clojure
(defn fib-seq [a b] (lazy-seq (cons a (fib-seq b (+ a b)))))
(take 10 (fib-seq 0 1))                 ; => (0 1 1 2 3 5 8 13 21 34)

(def fibs (lazy-cat [0 1] (map2 + fibs (rest fibs))))
(nth fibs 60)                           ; => 1548008755920

(def parsed (lazy-seq (map parse lines)))   ; a view, cached: parse runs once per line
(realized? parsed)                      ; => false until something asks
```

`(lazy-seq body…)` is a `LazySeq`: a cell that runs `body` at most once, the
first time it is asked for anything, and remembers the answer element by
element. Where a view computes again on every walk, a lazy seq does not.

- **Write the end test with `empty?`.** The Seq protocol is total, so the
  Clojure body `(when-let [s (seq coll)] …)` becomes
  `(if (empty? s) nil (cons (f (first s)) (my-map f (rest s))))`. A body
  ported without that edit reaches `(first s)` on the empty seq and traps.
- A body may answer nil, a list, any other seq or seqable collection, or
  another lazy seq. Anything else is an error naming its type.
- `(lazy-cat a b …)` concatenates without evaluating any of its arguments.
- `repeatedly` and `tree-seq` are lazy seqs.
- `(doall s)` forces a lazy seq to its end and answers it; `(realized? s)`
  says whether its body has run.
- **A body that forces its own cell is an error**, not a hang. **A body that
  traps leaves its cell failed**: later uses report it, and the seq has to be
  built again.
- A lazy seq keeps what it has realized for as long as its head is held.
- Arithmetic on a variable of the enclosing function is untyped inside the
  body (the compiler hints): `(lazy-seq (let [i@Int i] …))` types it.

---

## Maps and sets

```clojure
(get m :k) (assoc m :k 1) (dissoc m :k) (contains? m :k)
(keys m) (vals m) (merge a b)

(get-in {:a {:b 1}} [:a :b])            ; => 1
(assoc-in {} [:a :b] 1)                 ; => {:a {:b 1}}
(update {:a 1} :a inc)                  ; => {:a 2}
(update-in {:a {:b 1}} [:a :b] inc)     ; => {:a {:b 2}}
(update-keys m f) (update-vals m f)
(select-keys {:a 1 :b 2} [:a])          ; => {:a 1}
(merge-with + {:a 1} {:a 10})           ; => {:a 11}
```

A map entry is a two-element vector, so:

```clojure
(key [:a 1]) (val [:a 1]) (map-entry? e)
(find {:a 1} :a)                        ; => [:a 1], or nil
```

Sets: `hash-set` `disj` `union` `intersection` `difference` `subset?`
`superset?`.

---

## Strings

Strings are `Seqable Char`, so the whole sequence library already works on
them:

```clojure
(count "hello")                         ; => 5      characters, not bytes
(first "hi")                            ; => \h
(take 2 "hello")                        ; => (\h \e)
(reverse "abc")                         ; => (\c \b \a)
(every? (fn [c] (char? c)) "abc")       ; => true
(str "a" 1 2.5 \x)                      ; => "a12.5x"
```

A dedicated string library (`subs`, `split`, `join`, `trim`, `index-of`,
`upper-case`, …) is specified in `proposals/core-stdlib.md` §5.6 and is
**not yet implemented** — it is blocked on a substring primitive; see §4.2
there. There is no string escape syntax: use the `\newline`, `\tab`,
`\return` and `\space` character literals with `str`.
