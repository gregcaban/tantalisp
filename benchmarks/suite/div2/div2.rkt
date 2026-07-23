#lang racket
;;; DIV2 benchmark for Racket. Racket guarantees proper tail calls, so the
;;; direct (non-`recur`-annotated) recursive form already runs in constant
;;; stack space — no special idiom needed, unlike Clojure/JVM.

(define (div2-iter n acc)
  (if (<= n 1)
      acc
      (div2-iter (- n 2) (+ acc 1))))

(define (div2 n)
  (div2-iter n 0))

(define (main) (div2 1000000))
