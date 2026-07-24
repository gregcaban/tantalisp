;;; SUMF benchmark for Chez Scheme. `main` is the zero-arg workload thunk
;;; the tbench driver (driver.ss, appended after this file) calls in a loop.
;;; Same workload as sumf.tlsp: (reduce + 0.0 (range 8000)).
;;;
;;; Chez's default double printer does not switch to scientific notation for
;;; this magnitude, so `(display (main))` already prints "31996000.0"
;;; matching bench.toml's `expected` verbatim — no formatting workaround
;;; needed here (contrast with the Clojure/SBCL ports).

(define (sum-loop i acc)
  (if (= i 8000)
      acc
      (sum-loop (+ i 1) (+ acc i))))

(define (main) (sum-loop 0 0.0))
