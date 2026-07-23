;;; tbench timing driver for Chez Scheme — appended after the benchmark file
;;; by the harness. %WARMUP% / %ITERS% are substituted textually. Same line
;;; protocol as driver.tlsp: marker lines bench:warmup / bench:iters /
;;; bench:result, then bare values one per line.
;;;
;;; Invocation: `chez --script <file>` (confirmed: runs a plain file, no
;;; `#!` shebang or library wrapper needed).
;;;
;;; Timing source: (current-time 'time-monotonic) -> a time record with
;;; time-second / time-nanosecond; converted to a single integer-ns duration.
;;; Chez guarantees proper tail calls, so plain recursion (no `recur`-style
;;; annotation needed) is idiomatic and used throughout the suite ports.
;;;
;;; The benchmark file (concatenated before this one) must define a zero-arg
;;; `main`.

(define (monotonic-ns)
  (let ([t (current-time 'time-monotonic)])
    (+ (* (time-second t) 1000000000) (time-nanosecond t))))

(display "bench:warmup") (newline)
(do ([i 0 (+ i 1)]) ((= i %WARMUP%))
  (let* ([t0 (monotonic-ns)]
         [r (main)]
         [t1 (monotonic-ns)])
    (display (- t1 t0)) (newline)))

(display "bench:iters") (newline)
(do ([i 0 (+ i 1)]) ((= i %ITERS%))
  (let* ([t0 (monotonic-ns)]
         [r (main)]
         [t1 (monotonic-ns)])
    (display (- t1 t0)) (newline)))

(display "bench:result") (newline)
(display (main)) (newline)
