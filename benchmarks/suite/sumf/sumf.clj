;;; SUMF benchmark for Clojure. `main` is the zero-arg workload thunk the
;;; tbench driver (driver.clj, appended after this file) calls in a loop.
;;; Same workload as sumf.tlsp: (reduce + 0.0 (range 8000)).
;;;
;;; Float-format note: the JVM's default Double.toString (what println uses)
;;; switches to scientific notation for magnitudes >= 1e7, so the raw result
;;; (3.1996e7) would print as "3.1996E7" — not the "31996000.0" the bench.toml
;;; `expected` string (and tantalisp's own float printer) requires. This does
;;; NOT change the computed value (main below still returns the same double
;;; `reduce` produces) — it only customizes how *that* value is printed, via
;;; Clojure's normal print-method multimethod dispatch (a supported extension
;;; point, not a monkeypatch of core printing internals). Scoped to
;;; java.lang.Double only, so it can't affect anything else the driver prints
;;; (warmup/iters timings are longs).

(defmethod print-method Double [d ^java.io.Writer w]
  (.write w (format "%.1f" d)))

(defn main [] (reduce + 0.0 (range 8000)))
