;;; TRIANG benchmark for Clojure.

(defn tri [^long n]
  (if (= n 0)
    0
    (+ n (tri (dec n)))))

(defn main [] (tri 100))
