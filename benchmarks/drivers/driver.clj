;; tbench timing driver for Clojure — appended after the benchmark file by
;; the harness. %WARMUP% / %ITERS% are substituted textually. Same line
;; protocol as driver.tlsp: marker lines bench:warmup / bench:iters /
;; bench:result, then bare values one per line. Timing source: System/nanoTime
;; (already monotonic nanoseconds — no unit conversion needed, unlike Racket).
;; The benchmark file (concatenated before this one) must define a zero-arg
;; `main`.

(println "bench:warmup")
(dotimes [_ %WARMUP%]
  (let [t0 (System/nanoTime)
        r (main)
        t1 (System/nanoTime)]
    (println (- t1 t0))))

(println "bench:iters")
(dotimes [_ %ITERS%]
  (let [t0 (System/nanoTime)
        r (main)
        t1 (System/nanoTime)]
    (println (- t1 t0))))

(println "bench:result")
(println (main))
