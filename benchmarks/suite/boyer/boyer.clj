;;; BOYER benchmark for Clojure — ported verbatim in algorithm/structure
;;; from boyer.tlsp (read that file's header for full design rationale: the
;;; reduced 18-rule/3-variable rewrite-and-case-split engine, `(? name)`
;;; pattern-variable marker lists shared with browse.tlsp, `rules` as a
;;; map keyed by head operator symbol). `main` is the zero-arg workload
;;; thunk the tbench driver (driver.clj, appended after this file) calls
;;; in a loop.
;;;
;;; As in browse.clj, `list-empty?` (`= x '()`) stands in for tlsp's `nil?`
;;; since Clojure's `seq?` doesn't distinguish empty from non-empty seqs,
;;; and the "is this a (possibly empty) list?" case-split needs that
;;; distinction spelled out explicitly. `rules` is a Clojure map, same
;;; representation choice as the original.

(defn list-empty? [x] (= x '()))
(defn non-empty-list? [x] (and (seq? x) (not (list-empty? x))))

(defn match-var? [p] (if (non-empty-list? p) (= (first p) '?) false))

(defn lookup [var bindings]
  (if (list-empty? bindings)
    nil
    (if (= (first (first bindings)) var)
      (first bindings)
      (recur var (rest bindings)))))

(declare one-way-unify)

(defn one-way-unify-args [args1 args2 bindings]
  (if (list-empty? args1)
    (if (list-empty? args2) bindings 'fail)
    (if (list-empty? args2)
      'fail
      (one-way-unify-args (rest args1) (rest args2) (one-way-unify (first args1) (first args2) bindings)))))

(defn one-way-unify [term1 term2 bindings]
  (if (= bindings 'fail)
    'fail
    (if (match-var? term2)
      (let [b (lookup (second term2) bindings)]
        (if (nil? b)
          (cons (list (second term2) term1) bindings)
          (if (= (second b) term1) bindings 'fail)))
      (if (non-empty-list? term2)
        (if (non-empty-list? term1)
          (if (= (first term1) (first term2))
            (one-way-unify-args (rest term1) (rest term2) bindings)
            'fail)
          'fail)
        (if (= term1 term2) bindings 'fail)))))

(declare instantiate)

(defn instantiate-args [args bindings]
  (if (list-empty? args)
    '()
    (cons (instantiate (first args) bindings) (instantiate-args (rest args) bindings))))

(defn instantiate [pattern bindings]
  (if (match-var? pattern)
    (second (lookup (second pattern) bindings))
    (if (non-empty-list? pattern)
      (cons (first pattern) (instantiate-args (rest pattern) bindings))
      pattern)))

(defn V [n] (list '? n))

(def rules
  {'and (list
          (list (list 'and (V 'x) (V 'x)) (V 'x))
          (list (list 'and (V 'x) 'true) (V 'x))
          (list (list 'and 'true (V 'x)) (V 'x))
          (list (list 'and (V 'x) 'false) 'false)
          (list (list 'and 'false (V 'x)) 'false)
          (list (list 'and (V 'x) (list 'not (V 'x))) 'false)
          (list (list 'and (list 'not (V 'x)) (V 'x)) 'false))
   'or  (list
          (list (list 'or (V 'x) (V 'x)) (V 'x))
          (list (list 'or (V 'x) 'true) 'true)
          (list (list 'or 'true (V 'x)) 'true)
          (list (list 'or (V 'x) 'false) (V 'x))
          (list (list 'or 'false (V 'x)) (V 'x))
          (list (list 'or (V 'x) (list 'not (V 'x))) 'true)
          (list (list 'or (list 'not (V 'x)) (V 'x)) 'true))
   'not (list
          (list (list 'not (list 'not (V 'x))) (V 'x))
          (list (list 'not 'true) 'false)
          (list (list 'not 'false) 'true))
   'implies (list
          (list (list 'implies (V 'x) (V 'y)) (list 'or (list 'not (V 'x)) (V 'y))))})

(declare rewrite)

(defn rewrite-args [args]
  (if (list-empty? args)
    '()
    (cons (rewrite (first args)) (rewrite-args (rest args)))))

(defn try-rules [term rules-for]
  (if (list-empty? rules-for)
    term
    (let [rule (first rules-for)
          lhs (first rule)
          rhs (second rule)
          b (one-way-unify term lhs '())]
      (if (= b 'fail)
        (try-rules term (rest rules-for))
        (rewrite (instantiate rhs b))))))

(defn rewrite [term]
  (if (non-empty-list? term)
    (let [newterm (cons (first term) (rewrite-args (rest term)))
          rs (get rules (first newterm))]
      (if (nil? rs)
        newterm
        (try-rules newterm rs)))
    term))

(declare find-var)

(defn find-var-list [args]
  (if (list-empty? args)
    nil
    (let [v (find-var (first args))]
      (if (nil? v) (find-var-list (rest args)) v))))

(defn find-var [term]
  (if (non-empty-list? term)
    (find-var-list (rest term))
    (if (= term 'true) nil (if (= term 'false) nil term))))

(declare term-subst)

(defn term-subst-args [args var val]
  (if (list-empty? args)
    '()
    (cons (term-subst (first args) var val) (term-subst-args (rest args) var val))))

(defn term-subst [term var val]
  (if (non-empty-list? term)
    (cons (first term) (term-subst-args (rest term) var val))
    (if (= term var) val term)))

(defn tautp [term]
  (let [r (rewrite term)
        v (find-var r)]
    (if (nil? v)
      (if (= r 'true) 1 0)
      (if (= (tautp (term-subst r v 'true)) 1)
        (tautp (term-subst r v 'false))
        0))))

;; (implies (and (and (p|~p) (q|~q)) (r|~r)) (p&q&r | ~p | ~q | ~r)) — a
;; genuine tautology, 3 free variables (8 case-split leaves).
(def theorem
  (list 'implies
    (list 'and
      (list 'and (list 'or 'p (list 'not 'p)) (list 'or 'q (list 'not 'q)))
      (list 'or 'r (list 'not 'r)))
    (list 'or
      (list 'and 'p (list 'and 'q 'r))
      (list 'or (list 'not 'p) (list 'or (list 'not 'q) (list 'not 'r))))))

(defn boyer-loop [n acc]
  (if (<= n 0)
    acc
    (recur (- n 1) (+ acc (tautp theorem)))))

(defn main [] (boyer-loop 3 0))
