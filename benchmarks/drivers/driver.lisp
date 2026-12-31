;;; tbench timing driver for SBCL — appended after the benchmark file by
;;; the harness. %WARMUP% / %ITERS% are substituted textually. Same line
;;; protocol as driver.tlsp: marker lines bench:warmup / bench:iters /
;;; bench:result, then bare values one per line.
;;;
;;; Invocation: `sbcl --script <file>`. SBCL's *evaluator-mode* defaults to
;;; :compile (confirmed: `(compiled-function-p (symbol-function 'fib))` is T
;;; under --script with no extra declaims) — toplevel DEFUNs are compiled,
;;; not tree-walked, so this is representative of normal SBCL usage. No
;;; `(declaim (optimize (speed 3)))` needed/added.
;;;
;;; Timing source: (get-internal-real-time), scaled by
;;; internal-time-units-per-second (1,000,000 on SBCL, i.e. microsecond
;;; resolution) to integer nanoseconds. Not guaranteed monotonic across all
;;; SBCL/OS combos the way a true monotonic clock is, but internal-real-time
;;; is wall-clock-since-start and adequate for a single-process,
;;; non-suspended benchmark run.
;;;
;;; The benchmark file (concatenated before this one) must define a zero-arg
;;; `main`.

(defconstant +ns-per-tick+ (/ 1000000000 internal-time-units-per-second))

(format t "bench:warmup~%")
(dotimes (i %WARMUP%)
  (let* ((t0 (get-internal-real-time))
         (r (main))
         (t1 (get-internal-real-time)))
    (declare (ignore r))
    (format t "~d~%" (* (- t1 t0) +ns-per-tick+))))

(format t "bench:iters~%")
(dotimes (i %ITERS%)
  (let* ((t0 (get-internal-real-time))
         (r (main))
         (t1 (get-internal-real-time)))
    (declare (ignore r))
    (format t "~d~%" (* (- t1 t0) +ns-per-tick+))))

(format t "bench:result~%")
(format t "~a~%" (main))
