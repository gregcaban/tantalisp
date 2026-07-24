#lang racket
;;; DERIV benchmark for Racket. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.rkt, appended after this file) calls in a loop.

(define (deriv e)
  (if (pair? e)
      (let ([op (car e)])
        (cond
          [(equal? op '+) (cons '+ (map deriv (cdr e)))]
          [(equal? op '-) (cons '- (map deriv (cdr e)))]
          [(equal? op '*) (list '+
                            (list '* (cadr e) (deriv (caddr e)))
                            (list '* (deriv (cadr e)) (caddr e)))]
          [(equal? op '/) (list '-
                            (list '/ (deriv (cadr e)) (caddr e))
                            (list '/
                              (list '* (cadr e) (deriv (caddr e)))
                              (list '* (caddr e) (caddr e))))]
          [else 'unsupported]))
      (if (equal? e 'x) 1 0)))

(define (leaf-count e)
  (if (pair? e)
      (apply + (map leaf-count e))
      1))

(define expr '(+ (* 3 x x) (* a x x) (* b x) 5))

(define (deriv-loop n acc)
  (if (<= n 0)
      acc
      (deriv-loop (- n 1) (+ acc (leaf-count (deriv expr))))))

(define (main) (deriv-loop 100 0))
