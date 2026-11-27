(ns transducers-demo)

(defn main []
  (let [xf (comp (filter odd?) (map inc) (take 3))]
    (println (transduce xf + (range 20)) (transduce xf + 10 (range 20)))
    (println (into [] xf (range 20)) (into [] xf (range 4))))
  (println (into [] (comp (mapcat #(vector % (- %))) (take 3)) [1 2 3]))
  (println (into [] (comp cat (take 3)) [[1 2] [3 4] [5]]))
  (println (into [] (partition-all 2) (range 5)))
  (println (into [] (comp (partition-by even?) (take 1)) [2 4 1 3 6]))
  (println (into [] (comp (dedupe) (distinct)) [nil nil 1 1 nil 2 1]))
  (println (into [] (keep-indexed (fn [i x] (when (odd? i) x))) [:a :b :c :d]))
  (println (into [] (comp (drop 1) (drop-while odd?) (take-while #(< % 6))) (range 9)))
  (println (into [] (comp (interpose :separator) (take 2)) [:a :b :c]))
  (println (into [] (comp (take-nth 2) (replace {2 :two}) (random-sample 1)) (range 5)))
  (println (vec (take 4 (sequence (map inc) (iterate inc 0)))))
  (println (vec (sequence (map +) [1 2 3] [10 20])))
  (let [hits (atom 0)
        values (sequence (map (fn [x] (swap! hits inc) x)) (iterate inc 0))]
    (println (first values) (< @hits 50) (first values)))
  (let [values (eduction (map inc) (take 2) (range 5))]
    (println (reduce + 0 values) (into [] values) (into [] values)))
  (let [finalizations (atom 0)
        finish (fn [result] (swap! finalizations inc) (count result))
        rf (completing conj finish)]
    (println (transduce (take 2) rf [] (iterate inc 0)) @finalizations)))
