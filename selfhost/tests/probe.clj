(ns probe
  (:require [cljd.string :as str]
            [dart:math :as math]))

(defn arities
  ([] "zero")
  ([x] (str "one:" x))
  ([x & more] (str "many:" x "+" (count more))))

(defn destr [{:keys [a b] :or {b 9} :as m} [x y & r]]
  (str a "/" b "/" (count m) "/" x "/" y "/" (count r)))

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
    (finally (println "finally"))))
