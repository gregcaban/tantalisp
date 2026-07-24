;;; BROWSE benchmark for SBCL — ported verbatim in algorithm/structure from
;;; browse.tlsp (read that file's header for full design rationale:
;;; unit-as-property-list, `(? name)` pattern-variable marker lists, the
;;; in-file LCG). `main` is the zero-arg workload thunk the tbench driver
;;; (driver.lisp, appended after this file) calls in a loop.
;;;
;;; Common Lisp's NIL doubles as both the empty list and boolean false —
;;; same "single universal empty/nothing value" property Scheme's '() has
;;; — so this port needs no extra emptiness guard (contrast browse.clj).
;;; `consp` for "non-empty list", `null` for "is nil/empty list".

(defun match-var? (p) (if (consp p) (equal (car p) '?) nil))

(defun lookup (var bindings)
  (if (null bindings)
      nil
      (if (equal (car (car bindings)) var)
          (car bindings)
          (lookup var (cdr bindings)))))

(defun match-variable (var datum bindings)
  (let ((b (lookup var bindings)))
    (if (null b)
        (cons (list var datum) bindings)
        (if (equal (car (cdr b)) datum) bindings 'fail))))

(defun match (pattern datum bindings)
  (if (equal bindings 'fail)
      'fail
      (if (null pattern)
          (if (null datum) bindings 'fail)
          (if (match-var? pattern)
              (match-variable pattern datum bindings)
              (if (consp pattern)
                  (if (consp datum)
                      (match (cdr pattern) (cdr datum) (match (car pattern) (car datum) bindings))
                      'fail)
                  (if (equal pattern datum) bindings 'fail))))))

(defun next-state (state) (mod (+ (* state 1103515245) 12345) 2147483648))

(defun make-unit (n state)
  (let* ((s1 (next-state state))
         (va (mod s1 5))
         (s2 (next-state s1))
         (vb (mod s2 5))
         (s3 (next-state s2))
         (vc (mod s3 5))
         (uname (list 'unit n)))
    (list (list uname 'a va 'b vb 'c vc) s3)))

(defun build-units (n state acc)
  (if (<= n 0)
      acc
      (let* ((pr (make-unit n state))
             (unit (car pr))
             (newstate (car (cdr pr))))
        (build-units (- n 1) newstate (cons unit acc)))))

(defparameter *units* (build-units 40 42 '()))

(defparameter *patterns* (list
  (list (list '? 'nm) 'a 0 'b (list '? 'v) 'c (list '? 'v))
  (list (list '? 'nm) 'a (list '? 'v) 'b (list '? 'v) 'c (list '? 'w))
  (list (list '? 'nm) 'a 3 'b (list '? 'v) 'c 4)
  (list (list '? 'nm) 'a (list '? 'v) 'b 0 'c (list '? 'w))
  (list (list '? 'nm) 'a (list '? 'v) 'b (list '? 'w) 'c (list '? 'v))
  (list (list '? 'nm) 'a 1 'b 1 'c 1)))

(defun match-count (p u) (if (equal (match p u '()) 'fail) 0 1))

(defun match-pattern-all (p us)
  (if (null us)
      0
      (+ (match-count p (car us)) (match-pattern-all p (cdr us)))))

(defun match-all-patterns (ps us)
  (if (null ps)
      0
      (+ (match-pattern-all (car ps) us) (match-all-patterns (cdr ps) us))))

(defun browse-loop (n acc)
  (if (<= n 0)
      acc
      (browse-loop (- n 1) (+ acc (match-all-patterns *patterns* *units*)))))

(defun main () (browse-loop 4 0))
