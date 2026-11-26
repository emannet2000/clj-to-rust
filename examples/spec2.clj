(ns spec2
  (:require [clojure.spec.alpha :as s]
            [clojure.spec.gen.alpha :as gen]
            [clojure.spec.test.alpha :as stest]))

(s/def ::age (s/and int? #(>= % 0)))
(s/def ::name string?)
(s/def ::tags (s/coll-of keyword? :kind vector? :max-count 3))
(s/def ::person (s/keys :req-un [::name ::age] :opt-un [::tags]))
(s/def ::point (s/tuple int? int?))
(s/def ::ingredient (s/cat :quantity number? :unit keyword?))
(s/def ::args (s/cat :flag (s/? boolean?) :names (s/* string?) :count (s/+ int?)))
(s/def ::shape (s/or :circle (s/keys :req-un [::r]) :square (s/keys :req-un [::side])))
(s/def ::r pos-int?)
(s/def ::side pos-int?)
(s/def ::color #{:red :green :blue})
(s/def ::scores (s/map-of keyword? (s/int-in 0 101)))

(defn add [a b] (+ a b))
(s/fdef add
  :args (s/cat :a int? :b int?)
  :ret int?
  :fn #(= (:ret %) (+ (-> % :args :a) (-> % :args :b))))

(s/def ::flag (s/conformer (fn [x]
                             (case x "on" true "off" false ::s/invalid))
                           #(if % "on" "off")))

(defn main []
  (let [snapshot (s/registry)
        flag (s/and ::flag boolean?)]
    (println (s/conform flag "on") (s/valid? flag "off") (s/unform flag false))
    (println (s/invalid? (s/conform flag "unknown"))
             (some? (s/explain-data flag "unknown")))
    (println (contains? snapshot ::flag)
             (= 'clojure.spec.alpha/conformer (first (s/form ::flag))))
    (s/def ::flag nil)
    (println (contains? snapshot ::flag) (nil? (s/get-spec ::flag))))
  (println (s/valid? ::person {:name "Ada" :age 36}) (s/valid? ::person {:name "Ada" :age -1}))
  (println (s/conform ::ingredient [2 :cups]))
  (println (s/conform ::args [true "a" "b" 1 2]) (s/conform ::args [3]))
  (println (s/conform ::shape {:r 2}) (s/conform ::shape {:side 3}))
  (println (s/valid? ::args ["a"]))
  (print (s/explain-str ::age -1))
  (print (s/explain-str ::person {:name "Ada"}))
  (print (s/explain-str ::person {:name 1 :age 2}))
  (print (s/explain-str ::ingredient [2 "cups"]))
  (print (s/explain-str ::ingredient [2 :cups :extra]))
  (print (s/explain-str ::point [1 "x"]))
  (print (s/explain-str ::scores {:a 200}))
  (println (s/explain-str ::age 3))
  (let [d (s/explain-data ::age -1)]
    (println (map :pred (::s/problems d)) (::s/value d)))
  (println (s/form ::person))
  (println (s/form ::args))
  (println (s/describe ::age))
  (println (every? #(s/valid? ::person %) (gen/sample (s/gen ::person) 20)))
  (println (every? #(s/valid? ::args %) (gen/sample (s/gen ::args) 20)))
  (println (every? #(s/valid? ::color %) (gen/sample (s/gen ::color) 10)))
  (println (every? #(s/valid? ::scores %) (gen/sample (s/gen ::scores) 10)))
  (println (count (s/exercise ::point 5)) (every? (fn [[v c]] (= v c)) (s/exercise ::point 5)))
  (println (every? #(<= 1 % 5) (gen/sample (gen/choose 1 5) 20))
           (every? #{:a :b} (gen/sample (gen/elements [:a :b]) 10))
           (every? even? (gen/sample (gen/fmap #(* 2 %) (gen/choose 0 10)) 10)))
  (let [[r] (stest/check `add {:clojure.spec.test.check/opts {:num-tests 50}})]
    (println (:sym r) (-> r :clojure.spec.test.check/ret :result) (-> r :clojure.spec.test.check/ret :num-tests)))
  (println (try (s/assert ::age -5) (catch Exception e (first (clojure.string/split-lines (ex-message e)))))))
