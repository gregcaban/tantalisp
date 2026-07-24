;;; MAPFILTER benchmark for Chez Scheme. `main` is the zero-arg workload
;;; thunk the tbench driver (driver.ss, appended after this file) calls in
;;; a loop. Same workload as mapfilter.tlsp: increment-then-sum over the
;;; elements of (range 5000) greater than 1250.
;;;
;;; `iota` is a Chez built-in (not R6RS-standard) used here for `(range
;;; 5000)` — matches the deriv.ss port's convention of leaning on Chez
;;; extensions where convenient.

(define (inc1 a) (+ a 1))
(define (big x) (> x 1250))

(define (main) (apply + (map inc1 (filter big (iota 5000)))))
