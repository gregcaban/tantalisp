#lang racket
;;; TRIANG benchmark for Racket.

(define (tri n)
  (if (= n 0)
      0
      (+ n (tri (- n 1)))))

(define (main) (tri 100))
