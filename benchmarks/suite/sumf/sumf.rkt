#lang racket
;;; SUMF benchmark for Racket. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.rkt, appended after this file) calls in a loop.
;;; Same workload as sumf.tlsp: (reduce + 0.0 (range 8000)).
;;;
;;; Racket's default double printer does not switch to scientific notation
;;; for this magnitude, so `(displayln (main))` already prints "31996000.0"
;;; matching bench.toml's `expected` verbatim — no formatting workaround
;;; needed here (contrast with the Clojure/SBCL ports).

(define (main)
  (for/fold ([acc 0.0]) ([i (in-range 8000)])
    (+ acc i)))
