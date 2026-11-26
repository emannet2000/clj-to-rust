(ns probe
  (:require [clojure.string :as str]
            [clojure.math :as math]))

(defn arities
  ([] "zero")
  ([x] (str "one:" x))
  ([x & more] (str "many:" x "+" (count more))))

(defn destr [{:keys [a b] :or {b 9} :as m} [x y & r]]
  (str a "/" b "/" (count m) "/" x "/" y "/" (count r)))

(def ^:dynamic *depth* 1)
(defn depth-plus [n] (+ *depth* n))

(defn attempt [n]
  (if (< n 2) (throw (ex-info "fail" {:n n})) n))

(defn retry [n]
  (try (attempt n)
       (catch Exception e (recur (inc n)))))

(defprotocol Area (area [this]))
(defrecord Sq [side] Area (area [_] (* side side)))
(extend-type String Area (area [s] (count s)))

(defmulti describe :kind)
(defmethod describe :circle [_] "round")
(defmethod describe :default [_] "unknown")

(defn main []
  (println (arities))
  (println (arities 1))
  (println (arities 1 2 3))
  (println (destr {:a 1 :c 3} [10 20 30 40]))
  (println (:a {:a 42}))
  (println ({:k "v"} :k))
  (println ([10 20] 1))
  (println (:missing {:a 1} :dflt))
  (println ({:a 1} :missing :dflt))
  (println ([10 20] 5 :none))
  (let [a (atom 0)]
    (dotimes [i 3] (swap! a + i))
    (println @a))
  (println (-> 5 inc (* 2) (- 1)))
  (println (->> [1 2 3 4] (map inc) (filter even?) (reduce +)))
  (println (case 3 1 "one" 2 "two" "other"))
  (println (cond false 1 (= 1 1) "yes" :else "no"))
  (doseq [x [1 2 3 4] :when (even? x) :let [y (* x 10)]] (print y " "))
  (println)
  (println ((fn [n] (loop [i 0 acc 1] (if (>= i n) acc (recur (inc i) (* acc 2))))) 5))
  (println ((fn f [n] (if (<= n 1) 1 (* n (f (dec n))))) 5))
  (println (#(+ %1 %2) 3 4))
  (println (str/join "," (map str/upper-case ["a" "b"])))
  (println (math/sqrt 81))
  (try
    (throw "boom")
    (catch Exception e (println "caught" e))
    (finally (println "finally")))
  (println (retry 0))
  (println (loop [i 0 acc []]
             (if (< i 3)
               (try (try (recur (inc i) (conj acc i))
                         (finally (print "f" i " ")))
                    (catch Exception e :never))
               acc)))
  (println (binding [*depth* 5] (depth-plus 1)) (depth-plus 1))
  (println (loop [i 0] (binding [*depth* i] (if (< i 3) (recur (inc i)) (depth-plus 10)))))
  (println (area (->Sq 3)) (area "abc") (satisfies? Area (->Sq 1)) (:side (->Sq 4)))
  (println (describe {:kind :circle}) (describe {:kind :other}))
  (println (take 5 (iterate inc 10)) (take 3 (map * (range) (repeat 2))))
  (println (for [x [1 2 3] y [:a :b] :when (odd? x)] [x y]))
  (letfn [(ev? [n] (if (zero? n) true (od? (dec n))))
          (od? [n] (if (zero? n) false (ev? (dec n))))]
    (println (ev? 10) (od? 7)))
  (println (reduce (fn [acc x] (if (> x 3) (reduced acc) (+ acc x))) 0 (range)))
  (try
    (throw (ex-info "typed" {:code 7}))
    (catch IllegalStateException e (println "wrong handler"))
    (catch ExceptionInfo e (println "ex-info" (:code (ex-data e)))))
  (println (.toUpperCase "abc") (.. " x " (trim) (toUpperCase)) @(delay (+ 1 2))))
