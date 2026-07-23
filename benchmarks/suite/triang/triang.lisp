;;; TRIANG benchmark for SBCL. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.lisp, appended after this file) calls in a loop.

(defun tri (n)
  (declare (fixnum n))
  (if (= n 0)
      0
      (+ n (tri (1- n)))))

(defun main () (tri 100))
