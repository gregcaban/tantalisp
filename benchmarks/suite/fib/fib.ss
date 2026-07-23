;;; Fibonacci benchmark for Chez Scheme. `main` is the zero-arg workload
;;; thunk the tbench driver (driver.ss, appended after this file) calls in
;;; a loop.

(define (fib n)
  (if (< n 2)
      1
      (+ (fib (- n 1)) (fib (- n 2)))))

(define (main) (fib 30))
