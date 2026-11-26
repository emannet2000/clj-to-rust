(ns macros2
  (:require [clojure.string :as str]))

;; loop/recur and -> in macro code
(defmacro repeat-form [n form]
  (loop [i 0 acc []]
    (if (< i n)
      (recur (inc i) (conj acc form))
      `(do ~@acc))))

(defmacro make-getters [& fields]
  `(do ~@(for [f fields]
           `(defn ~(symbol (str "get-" (name f))) [m#] (get m# ~(keyword f))))))

(defmacro kind-of [x]
  (case (-> x class-name-of-form)
    :sym `(quote ~x)
    :num (* 2 x)
    :other "other"))

(defn class-name-of-form [x]
  (cond (symbol? x) :sym (number? x) :num :else :other))

(defmacro defenum [ename & vals]
  (let [{:keys [prefix] :or {prefix "E"}} (when (map? (first vals)) (first vals))
        vals (if (map? (first vals)) (rest vals) vals)]
    `(def ~ename ~(vec (map-indexed (fn [i v] [(keyword (str prefix "-" (name v))) i]) vals)))))

(defmacro shout-name [s]
  (-> s name str/upper-case (str "!")))

(defmacro safe-div [a b]
  (try (/ a b) (catch Exception e :div-error)))

(defmacro sum-to [n]
  ((fn [i acc] (if (zero? i) acc (recur (dec i) (+ acc i)))) n 0))

(defmacro count-chars [s]
  (let [m (atom 0)]
    (doseq [c (str s) :when (not= c \space)] (swap! m inc))
    @m))

(defmacro first-big [& xs]
  (when-let [x (first (filter #(> % 10) xs))] x))

(make-getters :a :b)
(defenum colors {:prefix "C"} red green)
(defenum sizes small big)

(defn main []
  (repeat-form 3 (println "hi"))
  (println (get-a {:a 1 :b 2}) (get-b {:a 1 :b 2}))
  (println (kind-of foo) (kind-of 21) (kind-of "s"))
  (println colors sizes)
  (println (shout-name hello))
  (println (safe-div 6 3) (sum-to 100) (count-chars "a b c") (first-big 1 20 30)))
