#lang racket
;;; MAPFILTER benchmark for Racket. `main` is the zero-arg workload thunk
;;; the tbench driver (driver.rkt, appended after this file) calls in a
;;; loop. Same workload as mapfilter.tlsp: increment-then-sum over the
;;; elements of (range 5000) greater than 1250.

(define (inc1 a) (+ a 1))
(define (big x) (> x 1250))

(define (main) (apply + (map inc1 (filter big (range 5000)))))
