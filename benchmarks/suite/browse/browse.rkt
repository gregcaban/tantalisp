#lang racket
;;; BROWSE benchmark for Racket — ported verbatim in algorithm/structure from
;;; browse.tlsp (read that file's header for full design rationale:
;;; unit-as-property-list, `(? name)` pattern-variable marker lists, the
;;; in-file LCG). `main` is the zero-arg workload thunk the tbench driver
;;; (driver.rkt, appended after this file) calls in a loop.
;;;
;;; `pair?` is used for "non-empty list" (excludes '()); `null?` for "is
;;; nil/empty list" — the standard Scheme split, matching tlsp's `list?` /
;;; `nil?` distinction exactly (unlike Clojure, where a single `seq?`
;;; predicate covers both empty and non-empty seqs, requiring the extra
;;; emptiness guard added in browse.clj).

(define (match-var? p) (if (pair? p) (equal? (car p) '?) #f))

(define (lookup var bindings)
  (if (null? bindings)
      '()
      (if (equal? (car (car bindings)) var)
          (car bindings)
          (lookup var (cdr bindings)))))

(define (match-variable var datum bindings)
  (let ([b (lookup var bindings)])
    (if (null? b)
        (cons (list var datum) bindings)
        (if (equal? (car (cdr b)) datum) bindings 'fail))))

(define (match pattern datum bindings)
  (if (equal? bindings 'fail)
      'fail
      (if (null? pattern)
          (if (null? datum) bindings 'fail)
          (if (match-var? pattern)
              (match-variable pattern datum bindings)
              (if (pair? pattern)
                  (if (pair? datum)
                      (match (cdr pattern) (cdr datum) (match (car pattern) (car datum) bindings))
                      'fail)
                  (if (equal? pattern datum) bindings 'fail))))))

(define (next-state state) (modulo (+ (* state 1103515245) 12345) 2147483648))

(define (make-unit n state)
  (let* ([s1 (next-state state)]
         [va (modulo s1 5)]
         [s2 (next-state s1)]
         [vb (modulo s2 5)]
         [s3 (next-state s2)]
         [vc (modulo s3 5)]
         [uname (list 'unit n)])
    (list (list uname 'a va 'b vb 'c vc) s3)))

(define (build-units n state acc)
  (if (<= n 0)
      acc
      (let* ([pair (make-unit n state)]
             [unit (car pair)]
             [newstate (car (cdr pair))])
        (build-units (- n 1) newstate (cons unit acc)))))

(define units (build-units 40 42 '()))

(define patterns (list
  (list (list '? 'nm) 'a 0 'b (list '? 'v) 'c (list '? 'v))
  (list (list '? 'nm) 'a (list '? 'v) 'b (list '? 'v) 'c (list '? 'w))
  (list (list '? 'nm) 'a 3 'b (list '? 'v) 'c 4)
  (list (list '? 'nm) 'a (list '? 'v) 'b 0 'c (list '? 'w))
  (list (list '? 'nm) 'a (list '? 'v) 'b (list '? 'w) 'c (list '? 'v))
  (list (list '? 'nm) 'a 1 'b 1 'c 1)))

(define (match-count p u) (if (equal? (match p u '()) 'fail) 0 1))

(define (match-pattern-all p us)
  (if (null? us)
      0
      (+ (match-count p (car us)) (match-pattern-all p (cdr us)))))

(define (match-all-patterns ps us)
  (if (null? ps)
      0
      (+ (match-pattern-all (car ps) us) (match-all-patterns (cdr ps) us))))

(define (browse-loop n acc)
  (if (<= n 0)
      acc
      (browse-loop (- n 1) (+ acc (match-all-patterns patterns units)))))

(define (main) (browse-loop 4 0))
