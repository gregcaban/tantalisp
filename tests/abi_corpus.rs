//! The ABI corpus — the *"nothing else changed"* acceptance test for
//! `one-abi-source-of-truth.md` fix (b).
//!
//! **Recorded under fix (a), 2026-08-23c, BEFORE (b) was written.** That
//! ordering is the whole point: a corpus recorded after the change it is meant
//! to check proves nothing.
//!
//! # What it pins, and what it deliberately does not
//!
//! (b) moves representation coercions out of codegen and into the IR. It
//! therefore **changes IR instruction counts by design** — a corpus keyed on
//! instruction or coercion counts would flag every intended change and be
//! useless. What must NOT change is the observable ABI:
//!
//! - the `(Type, Rep)` of every parameter and every return, and
//! - whether each call resolved `direct` / `indirect` / `method`.
//!
//! That is exactly what `(fn-type f)` reports, and why it carries no coercion
//! count.
//!
//! # The workload IS the coverage decision
//!
//! `fn-type` only sees specializations that were actually EXERCISED — clones
//! are minted on call. A corpus over map/filter/reduce alone would pin the seq
//! walk and say nothing about the dynamic seams, which is where (b) does most
//! of its work. So the workload deliberately spans:
//!
//! | row | seam |
//! |---|---|
//! | `fib` | direct self-recursion, fully monomorphized |
//! | `twice` | a HOF — a boxed fn arg beside a native scalar |
//! | `map-helper` | the prelude seq walk, reached through `map` |
//! | `bump.stub` | UNRESOLVED protocol dispatch (`calls=0/0/1`) |
//! | `bump.declret` / `bump.impl` | **the boxed<->native dispatch boundary** |
//!
//! The last pair is the one to watch. `:declared-returns` is `Int^Boxed` (the
//! dispatch contract, all-ptr by construction) while the impl clone answers
//! `Int^Native`. **Codegen reconciles those INLINE today — that reconciliation
//! is what (b) moves into the IR**, so if any single line here is allowed to
//! drift it must not be that one.
//!
//! # When a line changes
//!
//! A diff here is not automatically a failure — (b) may legitimately improve a
//! rep. But every change must be *deliberate and explained in the commit*, not
//! absorbed by editing the expectation. In particular `fib`'s `self=2/0` going
//! to `self=0/2` is the exact regression that cost 2.4 ms -> 413 ms twice,
//! caught both times only by the benchmark suite.

mod common;
use common::run;

/// Exercises every seam, then prints one `CORPUS` line per boundary.
const WORKLOAD: &str = r#"
(defn tr [m] (str (get m :type) "^" (get m :rep)))
(defn trs [v] (pp-join "," (map (fn [m] (tr m)) v)))
(defn sig [s]
  (str "(" (trs (get s :params)) ") -> " (tr (get s :returns))
       " self=" (str (get (get s :self-calls) :direct) "/" (get (get s :self-calls) :indirect))
       " calls=" (str (get (get s :calls) :direct) "/" (get (get s :calls) :indirect)
                      "/" (get (get s :calls) :method))))
(defn spec0 [f] (str "n=" (count (get f :specializations)) " " (sig (first (get f :specializations)))))

(def fib (fn [n] (if (<= n 1) 1 (+ (fib (- n 1)) (fib (- n 2))))))
(fib 10)
(def twice (fn [f x] (f (f x))))
(twice (fn [y] (* y 2)) 5)
(deftype Cell [n@Int])
(defprotocol (Bump T) (bump [c] T))
(extend-type Cell (Bump Int) (bump [c] (+ (.n c) 1)))
(bump (Cell. 1))
(map (fn [x] (+ x 1)) (list 1 2 3))

(println (str "CORPUS fib          " (spec0 (fn-type fib))))
(println (str "CORPUS twice        " (spec0 (fn-type twice))))
(println (str "CORPUS map-helper   " (spec0 (fn-type map-helper))))
(println (str "CORPUS bump.stub    " (sig (get (fn-type bump) :original))))
(def bi (first (get (fn-type bump) :impls)))
(println (str "CORPUS bump.declret " (tr (get bi :declared-returns))))
(println (str "CORPUS bump.impl    " (sig (first (get bi :specializations)))))
"#;

/// Frozen under fix (a). See the module docs before changing a line.
///
/// `map-helper` was re-recorded when `map` over a vector stopped walking a
/// `VecSeq`: the old row was the clone minted by `trs` mapping over the
/// `:params` vector, not by the workload's own `(map … (list 1 2 3))`. With
/// vectors on an index loop the only clone left is the list walk the row is
/// named for.
const EXPECTED: &[&str] = &[
    "CORPUS fib          n=1 (Int^:Native) -> Int^:Native self=2/0 calls=2/0/0",
    "CORPUS twice        n=1 ((Any) -> Any^:Boxed,Int^:Native) -> Int^:Native self=0/0 calls=2/0/0",
    "CORPUS map-helper   n=1 ((Any) -> Any^:Boxed,List<Int>^:Boxed) -> List<Int>^:Boxed self=1/0 calls=2/0/0",
    "CORPUS bump.stub    (Any^:Boxed) -> Any^:Boxed self=0/0 calls=0/0/1",
    "CORPUS bump.declret Int^:Boxed",
    "CORPUS bump.impl    (Cell^:Boxed) -> Int^:Native self=0/0 calls=0/0/0",
];

#[test]
fn abi_corpus_is_unchanged() {
    let (ok, out) = run(WORKLOAD);
    assert!(ok, "corpus workload crashed\n--- output ---\n{out}");

    let got: Vec<&str> = out.lines().filter(|l| l.starts_with("CORPUS ")).collect();

    // Report EVERY differing line at once — a whole-vec assert on a six-line
    // corpus is unreadable, and after (b) several may move together.
    let mut problems = Vec::new();
    for expected in EXPECTED {
        let label = &expected[..expected.find("  ").map(|i| i + 2).unwrap_or(expected.len())];
        match got.iter().find(|l| l.starts_with(label.trim_end())) {
            Some(actual) if actual == expected => {}
            Some(actual) => problems.push(format!("  CHANGED\n    was: {expected}\n    now: {actual}")),
            None => problems.push(format!("  MISSING\n    was: {expected}")),
        }
    }
    assert!(problems.is_empty(),
        "the ABI at one or more boundaries moved.\n\n{}\n\nThis is the \
         \"nothing else changed\" half of fix (b)'s acceptance test. A change here \
         may be legitimate, but it must be deliberate and explained — do not \
         edit the expectation to make this pass. See the module docs.\n\n\
         --- full output ---\n{out}",
        problems.join("\n"));

    assert_eq!(got.len(), EXPECTED.len(),
        "corpus emitted {} lines, expected {} — a boundary was added or dropped\n{out}",
        got.len(), EXPECTED.len());
}
