;;; SUM benchmark for Chez Scheme — trivial accumulate-sum loop, ported from
;;; sum.tlsp. Plain recursion is already tail-call-optimized by Chez
;;; (guaranteed proper tail calls).

(define (sum-to n acc)
  (if (< n 0)
      acc
      (sum-to (- n 1) (+ n acc))))

(define (main) (sum-to 500000 0))
