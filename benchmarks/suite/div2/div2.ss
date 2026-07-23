;;; DIV2 benchmark for Chez Scheme. Chez guarantees proper tail calls, so
;;; the direct recursive form runs in constant stack space — no special
;;; idiom needed, same as div2.rkt.

(define (div2-iter n acc)
  (if (<= n 1)
      acc
      (div2-iter (- n 2) (+ acc 1))))

(define (div2 n)
  (div2-iter n 0))

(define (main) (div2 1000000))
