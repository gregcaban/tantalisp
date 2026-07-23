;;; SUM benchmark for SBCL — trivial accumulate-sum loop, ported from
;;; sum.tlsp. `main` is the zero-arg workload thunk the tbench driver
;;; (driver.lisp, appended after this file) calls in a loop. SBCL optimizes
;;; this self-tail-call at normal optimization settings, so plain recursion
;;; is idiomatic here — same choice as div2.lisp/div2.rkt.

(defun sum-to (n acc)
  (declare (fixnum n acc))
  (if (< n 0)
      acc
      (sum-to (- n 1) (+ n acc))))

(defun main () (sum-to 500000 0))
