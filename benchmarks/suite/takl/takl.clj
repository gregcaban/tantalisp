;;; TAKL benchmark for Clojure.

(defn listn [^long n]
  (if (= n 0)
    '()
    (cons n (listn (dec n)))))

(defn shorterp [x y]
  (if (seq y)
    (if (seq x)
      (shorterp (rest x) (rest y))
      true)
    false))

(defn mas [x y z]
  (if (shorterp y x)
    (mas (mas (rest x) y z)
         (mas (rest y) z x)
         (mas (rest z) x y))
    z))

(def l18 (listn 18))
(def l12 (listn 12))
(def l6 (listn 6))

(defn main [] (mas l18 l12 l6))
