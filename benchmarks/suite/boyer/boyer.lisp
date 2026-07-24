;;; BOYER benchmark for SBCL — ported verbatim in algorithm/structure from
;;; boyer.tlsp (read that file's header for full design rationale: the
;;; reduced 18-rule/3-variable rewrite-and-case-split engine, `(? name)`
;;; pattern-variable marker lists shared with browse.tlsp, `rules` as a
;;; map keyed by head operator symbol). `main` is the zero-arg workload
;;; thunk the tbench driver (driver.lisp, appended after this file) calls
;;; in a loop.
;;;
;;; `rules` is an association list keyed by operator symbol (`assoc` with
;;; `eq`) — only 4 keys, so a plain alist is the idiomatic CL choice here
;;; (equivalent in spirit to the original map, same "lookup by head
;;; operator symbol" semantics); a `hash-table` would be overkill/less
;;; idiomatic for a fixed 4-entry static table.

(defun match-var? (p) (if (consp p) (equal (car p) '?) nil))

(defun lookup (var bindings)
  (if (null bindings)
      nil
      (if (equal (car (car bindings)) var)
          (car bindings)
          (lookup var (cdr bindings)))))

(defun one-way-unify-args (args1 args2 bindings)
  (if (null args1)
      (if (null args2) bindings 'fail)
      (if (null args2)
          'fail
          (one-way-unify-args (cdr args1) (cdr args2) (one-way-unify (car args1) (car args2) bindings)))))

(defun one-way-unify (term1 term2 bindings)
  (if (equal bindings 'fail)
      'fail
      (if (match-var? term2)
          (let ((b (lookup (car (cdr term2)) bindings)))
            (if (null b)
                (cons (list (car (cdr term2)) term1) bindings)
                (if (equal (car (cdr b)) term1) bindings 'fail)))
          (if (consp term2)
              (if (consp term1)
                  (if (equal (car term1) (car term2))
                      (one-way-unify-args (cdr term1) (cdr term2) bindings)
                      'fail)
                  'fail)
              (if (equal term1 term2) bindings 'fail)))))

(defun instantiate-args (args bindings)
  (if (null args)
      '()
      (cons (instantiate (car args) bindings) (instantiate-args (cdr args) bindings))))

(defun instantiate (pattern bindings)
  (if (match-var? pattern)
      (car (cdr (lookup (car (cdr pattern)) bindings)))
      (if (consp pattern)
          (cons (car pattern) (instantiate-args (cdr pattern) bindings))
          pattern)))

(defun V (n) (list '? n))

(defparameter *rules*
  (list
   (cons 'and (list
          (list (list 'and (V 'x) (V 'x)) (V 'x))
          (list (list 'and (V 'x) 'true) (V 'x))
          (list (list 'and 'true (V 'x)) (V 'x))
          (list (list 'and (V 'x) 'false) 'false)
          (list (list 'and 'false (V 'x)) 'false)
          (list (list 'and (V 'x) (list 'not (V 'x))) 'false)
          (list (list 'and (list 'not (V 'x)) (V 'x)) 'false)))
   (cons 'or (list
          (list (list 'or (V 'x) (V 'x)) (V 'x))
          (list (list 'or (V 'x) 'true) 'true)
          (list (list 'or 'true (V 'x)) 'true)
          (list (list 'or (V 'x) 'false) (V 'x))
          (list (list 'or 'false (V 'x)) (V 'x))
          (list (list 'or (V 'x) (list 'not (V 'x))) 'true)
          (list (list 'or (list 'not (V 'x)) (V 'x)) 'true)))
   (cons 'not (list
          (list (list 'not (list 'not (V 'x))) (V 'x))
          (list (list 'not 'true) 'false)
          (list (list 'not 'false) 'true)))
   (cons 'implies (list
          (list (list 'implies (V 'x) (V 'y)) (list 'or (list 'not (V 'x)) (V 'y)))))))

(defun rules-for (op)
  (let ((entry (assoc op *rules*)))
    (if entry (cdr entry) nil)))

(defun rewrite-args (args)
  (if (null args)
      '()
      (cons (rewrite (car args)) (rewrite-args (cdr args)))))

(defun try-rules (term rules-for-op)
  (if (null rules-for-op)
      term
      (let* ((rule (car rules-for-op))
             (lhs (car rule))
             (rhs (car (cdr rule)))
             (b (one-way-unify term lhs '())))
        (if (equal b 'fail)
            (try-rules term (cdr rules-for-op))
            (rewrite (instantiate rhs b))))))

(defun rewrite (term)
  (if (consp term)
      (let* ((newterm (cons (car term) (rewrite-args (cdr term))))
             (rs (rules-for (car newterm))))
        (if (null rs)
            newterm
            (try-rules newterm rs)))
      term))

(defun find-var-list (args)
  (if (null args)
      nil
      (let ((v (find-var (car args))))
        (if (null v) (find-var-list (cdr args)) v))))

(defun find-var (term)
  (if (consp term)
      (find-var-list (cdr term))
      (if (equal term 'true) nil (if (equal term 'false) nil term))))

(defun term-subst-args (args var val)
  (if (null args)
      '()
      (cons (term-subst (car args) var val) (term-subst-args (cdr args) var val))))

(defun term-subst (term var val)
  (if (consp term)
      (cons (car term) (term-subst-args (cdr term) var val))
      (if (equal term var) val term)))

(defun tautp (term)
  (let* ((r (rewrite term))
         (v (find-var r)))
    (if (null v)
        (if (equal r 'true) 1 0)
        (if (equal (tautp (term-subst r v 'true)) 1)
            (tautp (term-subst r v 'false))
            0))))

;; (implies (and (and (p|~p) (q|~q)) (r|~r)) (p&q&r | ~p | ~q | ~r)) — a
;; genuine tautology, 3 free variables (8 case-split leaves).
(defparameter *theorem*
  (list 'implies
    (list 'and
      (list 'and (list 'or 'p (list 'not 'p)) (list 'or 'q (list 'not 'q)))
      (list 'or 'r (list 'not 'r)))
    (list 'or
      (list 'and 'p (list 'and 'q 'r))
      (list 'or (list 'not 'p) (list 'or (list 'not 'q) (list 'not 'r))))))

(defun boyer-loop (n acc)
  (if (<= n 0)
      acc
      (boyer-loop (- n 1) (+ acc (tautp *theorem*)))))

(defun main () (boyer-loop 3 0))
