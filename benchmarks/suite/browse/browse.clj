;;; BROWSE benchmark for Clojure — ported verbatim in algorithm/structure
;;; from browse.tlsp (read that file's header for the full design rationale:
;;; unit-as-property-list, `(? name)` pattern-variable marker lists, the
;;; in-file LCG). `main` is the zero-arg workload thunk the tbench driver
;;; (driver.clj, appended after this file) calls in a loop.
;;;
;;; `seq?` is used (not `list?`) for the same reason as deriv.clj: `cons`
;;; results and other seqs need to count as lists here even though they
;;; aren't `clojure.lang.PersistentList`.

;; `list-empty?` mirrors tlsp's `nil?` — true only for the empty list '(),
;; false (never throwing) for atoms like symbols/ints. Kept distinct from
;; Clojure's real `nil?`/`nil`, which `lookup`'s not-found sentinel below
;; uses on its own terms.
(defn list-empty? [x] (= x '()))

(defn match-var? [p] (if (and (seq? p) (not (list-empty? p))) (= (first p) '?) false))

(defn lookup [var bindings]
  (if (list-empty? bindings)
    nil
    (if (= (first (first bindings)) var)
      (first bindings)
      (recur var (rest bindings)))))

(defn match-variable [var datum bindings]
  (let [b (lookup var bindings)]
    (if (nil? b)
      (cons (list var datum) bindings)
      (if (= (second b) datum) bindings 'fail))))

(defn match [pattern datum bindings]
  (if (= bindings 'fail)
    'fail
    (if (list-empty? pattern)
      (if (list-empty? datum) bindings 'fail)
      (if (match-var? pattern)
        (match-variable pattern datum bindings)
        (if (and (seq? pattern) (not (list-empty? pattern)))
          (if (and (seq? datum) (not (list-empty? datum)))
            (match (rest pattern) (rest datum) (match (first pattern) (first datum) bindings))
            'fail)
          (if (= pattern datum) bindings 'fail))))))

(defn next-state [state] (mod (+ (* state 1103515245) 12345) 2147483648))

(defn make-unit [n state]
  (let [s1 (next-state state)
        va (mod s1 5)
        s2 (next-state s1)
        vb (mod s2 5)
        s3 (next-state s2)
        vc (mod s3 5)
        uname (list 'unit n)]
    (list (list uname 'a va 'b vb 'c vc) s3)))

(defn build-units [n state acc]
  (if (<= n 0)
    acc
    (let [pair (make-unit n state)
          unit (first pair)
          newstate (second pair)]
      (recur (- n 1) newstate (cons unit acc)))))

(def units (build-units 40 42 '()))

(def patterns (list
  (list (list '? 'nm) 'a 0 'b (list '? 'v) 'c (list '? 'v))
  (list (list '? 'nm) 'a (list '? 'v) 'b (list '? 'v) 'c (list '? 'w))
  (list (list '? 'nm) 'a 3 'b (list '? 'v) 'c 4)
  (list (list '? 'nm) 'a (list '? 'v) 'b 0 'c (list '? 'w))
  (list (list '? 'nm) 'a (list '? 'v) 'b (list '? 'w) 'c (list '? 'v))
  (list (list '? 'nm) 'a 1 'b 1 'c 1)))

(defn match-count [p u] (if (= (match p u '()) 'fail) 0 1))

(defn match-pattern-all [p us]
  (if (nil? (seq us))
    0
    (+ (match-count p (first us)) (match-pattern-all p (rest us)))))

(defn match-all-patterns [ps us]
  (if (nil? (seq ps))
    0
    (+ (match-pattern-all (first ps) us) (match-all-patterns (rest ps) us))))

(defn browse-loop [n acc]
  (if (<= n 0)
    acc
    (recur (- n 1) (+ acc (match-all-patterns patterns units)))))

(defn main [] (browse-loop 4 0))
