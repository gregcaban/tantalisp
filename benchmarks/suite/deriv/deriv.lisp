;;; DERIV benchmark for SBCL. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.lisp, appended after this file) calls in a loop.

(defun deriv (e)
  (if (consp e)
      (let ((op (car e)))
        (cond
          ((eq op '+) (cons '+ (mapcar #'deriv (cdr e))))
          ((eq op '-) (cons '- (mapcar #'deriv (cdr e))))
          ((eq op '*) (list '+
                        (list '* (cadr e) (deriv (caddr e)))
                        (list '* (deriv (cadr e)) (caddr e))))
          ((eq op '/) (list '-
                        (list '/ (deriv (cadr e)) (caddr e))
                        (list '/
                          (list '* (cadr e) (deriv (caddr e)))
                          (list '* (caddr e) (caddr e)))))
          (t 'unsupported)))
      (if (eq e 'x) 1 0)))

(defun leaf-count (e)
  (if (consp e)
      (reduce #'+ (mapcar #'leaf-count e))
      1))

(defparameter *expr* '(+ (* 3 x x) (* a x x) (* b x) 5))

(defun deriv-loop (n acc)
  (if (<= n 0)
      acc
      (deriv-loop (- n 1) (+ acc (leaf-count (deriv *expr*))))))

(defun main () (deriv-loop 100 0))
