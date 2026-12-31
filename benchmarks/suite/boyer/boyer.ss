;;; BOYER benchmark for Chez Scheme — ported verbatim in algorithm/structure
;;; from boyer.tlsp (read that file's header for full design rationale: the
;;; reduced 18-rule/3-variable rewrite-and-case-split engine, `(? name)`
;;; pattern-variable marker lists shared with browse.tlsp, `rules` as a
;;; map keyed by head operator symbol). `main` is the zero-arg workload
;;; thunk the tbench driver (driver.ss, appended after this file) calls in
;;; a loop.
;;;
;;; `rules` uses Chez's native `eq-hashtable` (built once at load time, read
;;; only from `rewrite` afterwards) — matches the original's map-keyed-by-
;;; symbol representation choice.

(define (match-var? p) (if (pair? p) (equal? (car p) '?) #f))

(define (lookup var bindings)
  (if (null? bindings)
      '()
      (if (equal? (car (car bindings)) var)
          (car bindings)
          (lookup var (cdr bindings)))))

(define (one-way-unify-args args1 args2 bindings)
  (if (null? args1)
      (if (null? args2) bindings 'fail)
      (if (null? args2)
          'fail
          (one-way-unify-args (cdr args1) (cdr args2) (one-way-unify (car args1) (car args2) bindings)))))

(define (one-way-unify term1 term2 bindings)
  (if (equal? bindings 'fail)
      'fail
      (if (match-var? term2)
          (let ([b (lookup (car (cdr term2)) bindings)])
            (if (null? b)
                (cons (list (car (cdr term2)) term1) bindings)
                (if (equal? (car (cdr b)) term1) bindings 'fail)))
          (if (pair? term2)
              (if (pair? term1)
                  (if (equal? (car term1) (car term2))
                      (one-way-unify-args (cdr term1) (cdr term2) bindings)
                      'fail)
                  'fail)
              (if (equal? term1 term2) bindings 'fail)))))

(define (instantiate-args args bindings)
  (if (null? args)
      '()
      (cons (instantiate (car args) bindings) (instantiate-args (cdr args) bindings))))

(define (instantiate pattern bindings)
  (if (match-var? pattern)
      (car (cdr (lookup (car (cdr pattern)) bindings)))
      (if (pair? pattern)
          (cons (car pattern) (instantiate-args (cdr pattern) bindings))
          pattern)))

(define (V n) (list '? n))

(define rules (make-eq-hashtable))
(hashtable-set! rules 'and (list
          (list (list 'and (V 'x) (V 'x)) (V 'x))
          (list (list 'and (V 'x) 'true) (V 'x))
          (list (list 'and 'true (V 'x)) (V 'x))
          (list (list 'and (V 'x) 'false) 'false)
          (list (list 'and 'false (V 'x)) 'false)
          (list (list 'and (V 'x) (list 'not (V 'x))) 'false)
          (list (list 'and (list 'not (V 'x)) (V 'x)) 'false)))
(hashtable-set! rules 'or (list
          (list (list 'or (V 'x) (V 'x)) (V 'x))
          (list (list 'or (V 'x) 'true) 'true)
          (list (list 'or 'true (V 'x)) 'true)
          (list (list 'or (V 'x) 'false) (V 'x))
          (list (list 'or 'false (V 'x)) (V 'x))
          (list (list 'or (V 'x) (list 'not (V 'x))) 'true)
          (list (list 'or (list 'not (V 'x)) (V 'x)) 'true)))
(hashtable-set! rules 'not (list
          (list (list 'not (list 'not (V 'x))) (V 'x))
          (list (list 'not 'true) 'false)
          (list (list 'not 'false) 'true)))
(hashtable-set! rules 'implies (list
          (list (list 'implies (V 'x) (V 'y)) (list 'or (list 'not (V 'x)) (V 'y)))))

(define (rewrite-args args)
  (if (null? args)
      '()
      (cons (rewrite (car args)) (rewrite-args (cdr args)))))

(define (try-rules term rules-for)
  (if (null? rules-for)
      term
      (let* ([rule (car rules-for)]
             [lhs (car rule)]
             [rhs (car (cdr rule))]
             [b (one-way-unify term lhs '())])
        (if (equal? b 'fail)
            (try-rules term (cdr rules-for))
            (rewrite (instantiate rhs b))))))

(define (rewrite term)
  (if (pair? term)
      (let* ([newterm (cons (car term) (rewrite-args (cdr term)))]
             [rs (hashtable-ref rules (car newterm) '())])
        (if (null? rs)
            newterm
            (try-rules newterm rs)))
      term))

(define (find-var-list args)
  (if (null? args)
      '()
      (let ([v (find-var (car args))])
        (if (null? v) (find-var-list (cdr args)) v))))

(define (find-var term)
  (if (pair? term)
      (find-var-list (cdr term))
      (if (equal? term 'true) '() (if (equal? term 'false) '() term))))

(define (term-subst-args args var val)
  (if (null? args)
      '()
      (cons (term-subst (car args) var val) (term-subst-args (cdr args) var val))))

(define (term-subst term var val)
  (if (pair? term)
      (cons (car term) (term-subst-args (cdr term) var val))
      (if (equal? term var) val term)))

(define (tautp term)
  (let* ([r (rewrite term)]
         [v (find-var r)])
    (if (null? v)
        (if (equal? r 'true) 1 0)
        (if (equal? (tautp (term-subst r v 'true)) 1)
            (tautp (term-subst r v 'false))
            0))))

;; (implies (and (and (p|~p) (q|~q)) (r|~r)) (p&q&r | ~p | ~q | ~r)) — a
;; genuine tautology, 3 free variables (8 case-split leaves).
(define theorem
  (list 'implies
    (list 'and
      (list 'and (list 'or 'p (list 'not 'p)) (list 'or 'q (list 'not 'q)))
      (list 'or 'r (list 'not 'r)))
    (list 'or
      (list 'and 'p (list 'and 'q 'r))
      (list 'or (list 'not 'p) (list 'or (list 'not 'q) (list 'not 'r))))))

(define (boyer-loop n acc)
  (if (<= n 0)
      acc
      (boyer-loop (- n 1) (+ acc (tautp theorem)))))

(define (main) (boyer-loop 3 0))
