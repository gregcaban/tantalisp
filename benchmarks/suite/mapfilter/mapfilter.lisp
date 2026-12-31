;;; MAPFILTER benchmark for SBCL. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.lisp, appended after this file) calls in a loop.
;;; Same workload as mapfilter.tlsp: increment-then-sum over the elements
;;; of (range 5000) greater than 1250.

(defun range-list (n) (loop for i from 0 below n collect i))
(defun inc1 (a) (+ a 1))
(defun big (x) (> x 1250))

(defun main ()
  (reduce #'+ (mapcar #'inc1 (remove-if-not #'big (range-list 5000)))))
