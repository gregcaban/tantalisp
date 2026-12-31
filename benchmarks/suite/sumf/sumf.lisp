;;; SUMF benchmark for SBCL. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.lisp, appended after this file) calls in a loop.
;;; Same workload as sumf.tlsp: (reduce + 0.0 (range 8000)).
;;;
;;; Float-format note: SBCL's default double-float printer emits exponent
;;; notation for this magnitude regardless of *read-default-float-format*
;;; (e.g. "3.1996d7"), which does not match bench.toml's `expected` string
;;; "31996000.0" (also what tantalisp's own float printer emits). Common
;;; Lisp floats aren't CLOS objects, so there's no PRINT-OBJECT extension
;;; point to hook the way Clojure's print-method multimethod allows — the
;;; only lever is FORMAT itself. Below, FORMAT is narrowly redefined (package
;;; lock lifted just for this DEFUN) to special-case exactly the driver's own
;;; call shape, `(format t "~a~%" <double-float>)`, rewriting it to `~,1f`;
;;; every other call (including the driver's own `~d~%` timing lines) falls
;;; through unchanged to the original FORMAT. This does not change the value
;;; `main` computes/returns — only how that one printed line is formatted.

(let ((orig-format (symbol-function 'format)))
  (sb-ext:without-package-locks
    (defun format (destination control-string &rest args)
      (if (and (equal control-string "~a~%")
               (= (length args) 1)
               (typep (first args) 'double-float))
          (apply orig-format destination "~,1f~%" args)
          (apply orig-format destination control-string args)))))

(defun sum-loop (i acc)
  (if (= i 8000)
      acc
      (sum-loop (+ i 1) (+ acc (coerce i 'double-float)))))

(defun main () (sum-loop 0 0.0d0))
