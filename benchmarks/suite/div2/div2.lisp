;;; DIV2 benchmark for SBCL. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.lisp, appended after this file) calls in a loop.
;;; SBCL has no *guaranteed* TCO, but optimizes self-tail-calls like this at
;;; normal optimization settings, so plain recursion (no manual trampolining)
;;; is idiomatic here — same choice as div2.rkt.

(defun div2-iter (n acc)
  (declare (fixnum n acc))
  (if (<= n 1)
      acc
      (div2-iter (- n 2) (+ acc 1))))

(defun div2 (n)
  (declare (fixnum n))
  (div2-iter n 0))

(defun main () (div2 1000000))
