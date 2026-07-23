;;; TAK benchmark for SBCL. `main` is the zero-arg workload thunk the tbench
;;; driver (driver.lisp, appended after this file) calls in a loop.

(defun tak (x y z)
  (declare (fixnum x y z))
  (if (< y x)
      (tak (tak (the fixnum (1- x)) y z)
           (tak (the fixnum (1- y)) z x)
           (tak (the fixnum (1- z)) x y))
      z))

(defun main () (tak 18 12 6))
