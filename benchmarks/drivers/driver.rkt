;; tbench timing driver for Racket — appended after the benchmark file by
;; the harness. %WARMUP% / %ITERS% are substituted textually. Same line
;; protocol as driver.tlsp: marker lines bench:warmup / bench:iters /
;; bench:result, then bare values one per line.
;;
;; Timing source: `current-inexact-milliseconds` — this Racket (7.8) has no
;; `current-inexact-monotonic-milliseconds`, so this is wall-clock, not
;; monotonic; fine for single-process, non-suspended benchmark runs. Values
;; are converted to integer nanoseconds to match the other drivers' protocol
;; (bare Int-looking lines).
;;
;; No `#lang` line here on purpose — the benchmark file (concatenated before
;; this one) carries the sole `#lang racket` for the whole file; a second one
;; here would be a syntax error.
;; The benchmark file must define a zero-arg `main`.

(displayln "bench:warmup")
(for ([_ (in-range %WARMUP%)])
  (let* ([t0 (current-inexact-milliseconds)]
         [r (main)]
         [t1 (current-inexact-milliseconds)])
    (displayln (inexact->exact (round (* (- t1 t0) 1000000.0))))))

(displayln "bench:iters")
(for ([_ (in-range %ITERS%)])
  (let* ([t0 (current-inexact-milliseconds)]
         [r (main)]
         [t1 (current-inexact-milliseconds)])
    (displayln (inexact->exact (round (* (- t1 t0) 1000000.0))))))

(displayln "bench:result")
(displayln (main))
