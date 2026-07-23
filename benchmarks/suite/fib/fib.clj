;;; Fibonacci benchmark for Clojure. `main` is the zero-arg workload thunk
;;; the tbench driver (driver.clj, appended after this file) calls in a loop.

(defn fib [^long n]
  (if (< n 2)
    1
    (+ (fib (dec n)) (fib (- n 2)))))

(defn main [] (fib 30))
