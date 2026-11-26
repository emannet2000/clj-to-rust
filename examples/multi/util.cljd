(ns multi.util
  (:require [multi.shapes :as sh :refer [area]]
            [clojure.string :as str]))

(def counter (atom 0))

(defn helper [x]
  (swap! counter inc)
  (* x 10))

;; A local named like a library function shadows it.
(defn total-area [shapes]
  (let [helper (fn [acc s] (+ acc (area s)))]
    (reduce helper 0 shapes)))

(defn shout [s]
  (str (str/upper-case s) "!"))

(defn labels [shapes]
  (mapv sh/label shapes))

(defmacro twice [x]
  `(do ~x ~x))
