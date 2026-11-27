(ns spec2
  (:require [clojure.spec.alpha :as s]
            [clojure.spec.gen.alpha :as gen]
            [clojure.spec.test.alpha :as stest]))

(s/def ::age (s/and int? #(>= % 0)))
(s/def ::name string?)
(s/def ::alias (s/conformer clojure.string/upper-case clojure.string/lower-case))
(defmulti dispatch-spec :kind)
(defmethod dispatch-spec :person [_] (s/keys :req-un [::name]))
(s/def ::tagged (s/multi-spec dispatch-spec :kind))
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
  (let [pattern (s/& (s/+ int?) #(even? (count %)))]
    (println (boolean (s/regex? pattern)) (nil? (s/spec? pattern))
             (s/valid? pattern [1 2]) (s/valid? pattern [1])
             (= '(1 2) (s/unform pattern (s/conform pattern [1 2])))
             (some? (s/explain-data pattern [1]))))
  (let [signature (s/fspec :args (s/cat :x (s/int-in 0 10)) :ret int?)]
    (println (s/valid? signature inc) (s/valid? signature (constantly "bad"))
             (count (s/exercise-fn inc 3 signature))
             (int? ((gen/generate (s/gen signature)) 2))))
  (let [value (s/double-in :min 0.0 :max 1.0)]
    (println (s/valid? value 1.0) (s/valid? value 1)
             (s/valid? value (gen/generate (s/gen value)))))
  (let [start (java.util.Date. 0)
        end (java.util.Date. 10)
        period (s/inst-in start end)]
    (println (s/valid? period start) (s/inst-in-range? start end end)
             (s/valid? period (gen/generate (s/gen period)))
             (s/int-in-range? 9007199254740992 9007199254740993 9007199254740992)))
  (let [upper (s/conformer clojure.string/upper-case clojure.string/lower-case)]
    (println (= ["a"] (s/conform (s/every upper) ["a"]))
             (= ["A"] (s/conform (s/coll-of upper) ["a"]))
             (= {"a" "b"} (s/conform (s/every-kv upper upper) {"a" "b"}))
             (= {"a" "B"} (s/conform (s/map-of upper upper) {"a" "b"}))
             (= {"A" "B"} (s/conform (s/map-of upper upper :conform-keys true) {"a" "b"}))))
  (let [options (s/keys* :req-un [::age])
        args (s/cat :start int? :options options :end string?)]
    (println (s/conform args [0 :age 21 "end"])
             (s/valid? options [:age -1])
             (= '(:age 21) (s/unform options (s/conform options [:age 21])))))
  (println (s/valid? (s/every int?) (iterate inc 0)))
  (println (binding [s/*coll-check-limit* 1]
             (and (= 1 s/*coll-check-limit*)
                  (s/valid? (s/every int?) (list 1 "unchecked"))))
           (= 101 s/*coll-check-limit*)
           (binding [s/*fspec-iterations* 0]
             (s/valid? (s/fspec :args (s/cat :x int?) :ret int?) (constantly "unchecked"))))
  (println (s/valid? ::tagged {:kind :person :name "Ada"})
           (s/valid? ::tagged {:kind :missing})
           (s/valid? ::tagged (gen/generate (s/gen ::tagged))))
  (let [person (s/keys :req-un [(or ::name (and ::alias ::age))])]
    (println (s/valid? person {:name "Ada"})
             (s/valid? person {:alias "ada"})
             (= {:alias "ADA" :age 12} (s/conform person {:alias "ada" :age 12}))
             (= {:alias "ada" :age 12} (s/unform person {:alias "ADA" :age 12}))))
  (println (s/check-asserts?) (s/assert (throw "disabled spec was evaluated") -5))
  (s/check-asserts true)
  (println (try (s/assert ::age -5) (catch Exception e (first (clojure.string/split-lines (ex-message e)))))))
