;;; MAPFILTER benchmark for Clojure. `main` is the zero-arg workload thunk
;;; the tbench driver (driver.clj, appended after this file) calls in a
;;; loop. Same workload as mapfilter.tlsp: increment-then-sum over the
;;; elements of (range 5000) greater than 1250.

(defn inc1 [a] (+ a 1))
(defn big [x] (> x 1250))

(defn main [] (reduce + (map inc1 (filter big (range 5000)))))
