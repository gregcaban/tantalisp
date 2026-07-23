#lang racket
;;; TAK benchmark for Racket.

(define (tak x y z)
  (if (< y x)
      (tak (tak (- x 1) y z)
           (tak (- y 1) z x)
           (tak (- z 1) x y))
      z))

(define (main) (tak 18 12 6))
