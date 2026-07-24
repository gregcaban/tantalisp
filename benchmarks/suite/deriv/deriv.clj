;;; DERIV benchmark for Clojure. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.clj, appended after this file) calls in a loop.
;;;
;;; Note: `seq?` (not `list?`) is used throughout — `(cons '+ ...)` in the
;;; `+`/`-` branch below returns a `clojure.lang.Cons`, which satisfies
;;; `seq?` but not `list?`; using `list?` would make `leaf-count` treat a
;;; freshly-consed `+`/`-` subtree as a single opaque leaf instead of
;;; recursing into it, undercounting the result.

(defn deriv [e]
  (if (seq? e)
    (let [op (first e)]
      (cond
        (= op '+) (cons '+ (map deriv (rest e)))
        (= op '-) (cons '- (map deriv (rest e)))
        (= op '*) (list '+
                    (list '* (second e) (deriv (nth e 2)))
                    (list '* (deriv (second e)) (nth e 2)))
        (= op '/) (list '-
                    (list '/ (deriv (second e)) (nth e 2))
                    (list '/
                      (list '* (second e) (deriv (nth e 2)))
                      (list '* (nth e 2) (nth e 2))))
        :else 'unsupported))
    (if (= e 'x) 1 0)))

(defn leaf-count [e]
  (if (seq? e)
    (reduce + (map leaf-count e))
    1))

(def expr '(+ (* 3 x x) (* a x x) (* b x) 5))

(defn deriv-loop [n acc]
  (if (<= n 0)
    acc
    (recur (dec n) (+ acc (leaf-count (deriv expr))))))

(defn main [] (deriv-loop 100 0))
