;;; Fibonacci benchmark for SBCL. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.lisp, appended after this file) calls in a loop.

(defun fib (n)
  (declare (fixnum n))
  (if (< n 2)
      1
      (the fixnum (+ (fib (the fixnum (1- n)))
                     (fib (the fixnum (- n 2)))))))

(defun main () (fib 30))
