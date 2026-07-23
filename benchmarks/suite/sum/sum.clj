;;; SUM benchmark for Clojure — trivial accumulate-sum loop, ported from
;;; sum.tlsp. Uses `recur` for the tail-recursive accumulator, same rationale
;;; as div2.clj (no automatic TCO on the JVM).

(defn sum-to [^long n ^long acc]
  (if (< n 0)
    acc
    (recur (dec n) (+ n acc))))

(defn main [] (sum-to 500000 0))
