;;; DIV2 benchmark for Clojure.
;;;
;;; The tantalisp version (div2.tlsp) is plain non-tail-optimized recursion —
;;; tantalisp has no TCO yet (see CLAUDE.md). Idiomatic Clojure has no
;;; automatic TCO either (the JVM doesn't guarantee tail calls), so the
;;; direct port would stack-overflow at n=1000000 with a default stack. We
;;; use `recur`, Clojure's idiomatic explicit tail-call form, instead — this
;;; is each language's normal way of writing the same algorithm, not a
;;; different algorithm.

(defn div2-iter [^long n ^long acc]
  (if (<= n 1)
    acc
    (recur (- n 2) (+ acc 1))))

(defn div2 [^long n]
  (div2-iter n 0))

(defn main [] (div2 1000000))
