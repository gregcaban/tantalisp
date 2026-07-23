;;; TAKL (Takeuchi with Lists) benchmark for SBCL. `main` is the zero-arg
;;; workload thunk the tbench driver (driver.lisp, appended after this file)
;;; calls in a loop.

(defun listn (n)
  (declare (fixnum n))
  (if (= n 0)
      nil
      (cons n (listn (1- n)))))

(defun shorterp (x y)
  (if y
      (if x
          (shorterp (cdr x) (cdr y))
          t)
      nil))

(defun mas (x y z)
  (if (shorterp y x)
      (mas (mas (cdr x) y z)
           (mas (cdr y) z x)
           (mas (cdr z) x y))
      z))

(defparameter *l18* (listn 18))
(defparameter *l12* (listn 12))
(defparameter *l6* (listn 6))

(defun main () (mas *l18* *l12* *l6*))
